//! From a draft to the message that goes out.
//!
//! The way of a message: its text, pictures and files ([`content`]), then a header, then signature and
//! encryption by [`keys::protect`], which makes the copies. Whatever is large stays on the disk until somebody
//! reads the finished copies, and is encoded while they do.
//!
//! The reader of an encrypted message gets the header inside of it, where nobody on the way can read or change
//! it (RFC 9788). Outside, OpenPGP hides the subject. S/MIME leaves it visible, because hardly any program would
//! look for it inside, so a subject that is a secret keeps the message from being sent, see
//! [`secrets`](super::secrets).
//!
//! Nothing tells the recipients about this computer: not the Message-ID, which has the domain of the sender, not
//! the names of files, and there is no field for the name of the program.

pub(super) mod content;
mod copy;
#[cfg(test)]
mod tests;

use super::original::Original;
use super::people;
use super::secrets::{self, Outside};
use crate::keys::{self, Wish};
use crate::session::Session;
use content::Written;
pub(super) use content::a_few_at_a_time;
pub(super) use copy::{Copy, copy};
use pr_mime::{OutgoingHeaders, parse_headers, part_url, reply_references, wire_address};
use pr_store::BodyText;
use pr_types::api::{CryptoScheme, Draft, DraftKind, Identity};
use pr_types::{
    Address, Envelope, Error, ErrorKind, MessageHeaders, MessageSource, RemotePart, Result,
    Timestamp,
};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};

/// A message as it leaves. This is what [`outbox`](crate::outbox) puts into the store.
pub(crate) struct Built {
    /// As the user reads it in the conversation: Bcc included, and with the real subject.
    pub headers: MessageHeaders,
    /// Structure of the copy for Sent, or of what is encrypted in it.
    pub parts: Vec<RemotePart>,
    /// The text, readable also if the message is encrypted: it stays on this device.
    pub body: BodyText,
    /// What is sent, and to whom: one copy for To and Cc together. With encryption there is one more for
    /// everybody in Bcc, because a copy names the keys it can be opened with.
    pub copies: Vec<(Envelope, Arc<dyn MessageSource>)>,
    /// For Sent, with the Bcc line. `None` if the first copy will do.
    pub sent_copy: Option<Arc<dyn MessageSource>>,
}

/// See [`build_with`]. Nobody has allowed files that were encrypted to go out in clear.
#[cfg(test)]
pub(crate) async fn build(s: &Arc<Session>, draft: &Draft, date: Timestamp) -> Result<Built> {
    build_with(s, draft, date, false).await
}

/// Make the message of a draft that has been stored. `date` is when it is going to be sent, which for a
/// scheduled message is not now. Errors are for the user: a sender that does not exist any more is
/// `NotFound`, a recipient that is no address `Invalid`, and everything about keys `Crypto`.
///
/// Nothing is sent less protected than the draft wants, and nothing that was encrypted goes out in
/// clear. Files do only with `reveal_files`, after the user was asked about them, and only if that is
/// how the message is sent.
pub(crate) async fn build_with(
    s: &Arc<Session>,
    draft: &Draft,
    date: Timestamp,
    reveal_files: bool,
) -> Result<Built> {
    let (_, me) = people::sender(s, draft).await?;
    people::check_recipients(draft)?;
    let outside = match (draft.encrypt, draft.scheme) {
        (true, CryptoScheme::OpenPgp) => Outside::Nothing,
        (true, CryptoScheme::Smime) => Outside::Subject,
        (false, _) => Outside::Everything {
            but_files: reveal_files,
        },
    };
    secrets::check(s, draft, outside).await?;

    let written = written(s, draft).await?;
    let inside = header(s, &me, draft, date).await?;
    let is_part = draft.sign && (!draft.encrypt || draft.scheme == CryptoScheme::Smime);
    let outline = written
        .outline(&inside, &draft.bcc, is_part.then_some(draft.scheme))
        .await?;

    let mut outside = match outside {
        Outside::Nothing => inside.without_subject(),
        _ => inside.clone(),
    };
    let mut entity = written.entity().await?;
    if draft.sign || draft.encrypt {
        entity = entity.with_header(&inside, draft.encrypt.then_some(&outside))?;
    }
    // Everybody may read it, so it is only where servers and other programs look for it.
    outside.autocrypt = keys::autocrypt(s, &me).await?;
    let wish = Wish {
        scheme: Some(draft.scheme),
        sign: draft.sign,
        encrypt: draft.encrypt,
        to: people::emails(&draft.to),
        cc: people::emails(&draft.cc),
        bcc: people::emails(&draft.bcc),
        date,
    };
    let mut protected = keys::protect(s, &me, entity, wish).await?;
    let (mut copies, mut first) = (Vec::new(), None);
    while let Some(p) = protected.next().await? {
        let message: Arc<dyn MessageSource> = Arc::new(outside.message(&p.content)?);
        copies.push((envelope(&me, &p.recipients)?, message));
        first.get_or_insert(p.content);
    }
    let first = first.ok_or_else(|| Error::internal("The message has no copy"))?;
    let own = outside.own_copy(&draft.bcc, &first)?;
    let headers = shown_header(&own, outline.headers.subject).await?;
    Ok(Built {
        headers,
        parts: outline.parts,
        body: outline.body,
        copies,
        sent_copy: (!draft.bcc.is_empty()).then(|| Arc::new(own) as Arc<dyn MessageSource>),
    })
}

/// Text, pictures and files of a draft.
async fn written(s: &Arc<Session>, draft: &Draft) -> Result<Written> {
    // The original is only needed if there are pictures from it.
    let shows = |id| {
        let address = part_url(&s.options.resource_base, id, "");
        let mut texts = [Some(&draft.html), draft.quote_html.as_ref()]
            .into_iter()
            .flatten();
        texts.any(|t| t.contains(&address))
    };
    let is_forward = draft.kind == DraftKind::Forward;
    let original = match draft
        .related
        .filter(|id| (is_forward || !draft.plain_text) && shows(*id))
    {
        Some(id) => match Original::load(s, id).await {
            Ok(o) => Some(o),
            Err(e) if is_forward => {
                let why = "The pictures of the original message cannot be had at the moment. Try again later, or \
                           remove the quote.";
                return Err(Error::new(e.kind, why));
            }
            Err(_) => None,
        },
        None => None,
    };
    Written::read(s, draft, original.as_ref()).await
}

/// The header of a message, as its recipients read it.
pub(super) async fn header(
    s: &Arc<Session>,
    me: &Identity,
    draft: &Draft,
    date: Timestamp,
) -> Result<OutgoingHeaders> {
    let from = Address::new(Some(&me.name), &me.email);
    let mut h = OutgoingHeaders::new(from.clone(), date);
    if let Some(r) = me
        .reply_to
        .as_deref()
        .filter(|r| !r.trim().is_empty() && !r.eq_ignore_ascii_case(&me.email))
    {
        wire_address(r, true).map_err(|_| {
            Error::invalid(
                "The address for replies of this sender is not valid. Correct it in the settings.",
            )
        })?;
        h.reply_to = vec![Address::new(Some(&me.name), r)];
    }
    h.to.clone_from(&draft.to);
    h.cc.clone_from(&draft.cc);
    h.subject.clone_from(&draft.subject);
    h.high_priority = draft.high_priority;
    h.receipt_to = draft.request_receipt.then_some(from);
    // Only makes a difference for addresses that cannot be written in ASCII. Whether the server takes those is
    // found out when it is asked to.
    h.smtputf8 = true;
    if let Some(id) = draft.related.filter(|_| draft.kind != DraftKind::New) {
        match s.store.message(id).await {
            Ok(original) if draft.kind == DraftKind::Forward => {
                h.references = reply_references(&original.headers)
            }
            Ok(original) => h.answer(&original.headers),
            // Deleted in the meantime. The answer is still one.
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(h)
}

fn envelope(me: &Identity, recipients: &[String]) -> Result<Envelope> {
    Ok(Envelope {
        mail_from: wire_address(&me.email, true)?,
        rcpt_to: recipients
            .iter()
            .map(|r| wire_address(r, true))
            .collect::<Result<_>>()?,
        require_tls: false,
    })
}

/// Everything the store wants to know from the header of a finished message, with the subject that its reader
/// sees.
pub(super) async fn shown_header(
    message: &dyn MessageSource,
    subject: String,
) -> Result<MessageHeaders> {
    let mut reader = BufReader::new(message.open().await?);
    let mut header = Vec::new();
    loop {
        let start = header.len();
        let read = reader.read_until(b'\n', &mut header).await;
        read.map_err(|e| {
            Error::storage("The message could not be read").with_detail(e.to_string())
        })?;
        if matches!(header.get(start..), None | Some(b"" | b"\n" | b"\r\n")) {
            break;
        }
    }
    Ok(MessageHeaders {
        subject,
        ..parse_headers(&header)
    })
}
