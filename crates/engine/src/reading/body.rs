//! The text of a message, ready to be shown.

use super::attached::is_attached;
use super::decoded::{Decoded, decoded};
use super::pieces::Piece;
use super::{attachments, invites, letters, marks, receipts, remote};
use crate::compute::compute;
use crate::session::Session;
use pr_mime::{ImageKey, RenderInput, Rendered};
use pr_types::api::{Attachment, BodyReq, MessageBody, Security, SignatureState};
use pr_types::{ErrorKind, Result};
use std::borrow::Cow;
use std::sync::Arc;

/// For more attachments than this nobody looks whether they are here already.
const LOOK_UP: usize = 50;

pub(super) async fn get(s: &Arc<Session>, req: BodyReq) -> Result<MessageBody> {
    let d = decoded(s, req.message_id).await?;
    if let Some(why) = &d.unreadable {
        return Err(why.clone());
    }
    let with_images = !d.is_private() && (req.load_images || remote::is_allowed(s, &d).await?);
    if with_images && req.load_images {
        s.reading.web.agree(d.id);
    }
    let r = rendered(s, &d, with_images).await?;
    let own = letters::own_addresses(s, d.account_id).await?;
    let mut invite = invites::of(s, &d, own).await;
    if let Some(invite) = invite.as_mut().filter(|_| is_attached(d.id)) {
        // It was for somebody else, or came another time. As something to know, not to answer.
        "PUBLISH".clone_into(&mut invite.method);
    }
    let body = MessageBody {
        message_id: d.id,
        subject: d.protected_subject.clone(),
        html: r.html,
        links: r.links,
        plain: r.plain,
        blocked_images: r.blocked_images,
        blocked_trackers: r.blocked_trackers,
        images_loaded: r.images_loaded,
        truncated: r.truncated || d.truncated,
        security: d.security.clone(),
        attachments: attachments(s, &d, &r.used_parts).await?,
        invite,
    };
    // What stayed closed has not been read.
    if !is_attached(d.id) && (d.security.decrypted || !d.is_private()) {
        receipts::acknowledge(s, s.store.message(d.id).await?);
    }
    Ok(body)
}

/// Clean HTML of the message. If its design is too much for us, there is still its text.
pub(super) async fn rendered(
    s: &Arc<Session>,
    d: &Arc<Decoded>,
    with_images: bool,
) -> Result<Rendered> {
    let mut with_design = !marks::is_text_only(s, d.id).await?;
    loop {
        let (session, message) = (s.clone(), d.clone());
        match compute(move || render(&session, &message, with_images, with_design)).await {
            Ok(r) => {
                // The same every time, whatever is loaded from the web.
                let _ = d.shown.set(r.used_parts.clone());
                return Ok(r);
            }
            Err(e) if e.kind != ErrorKind::Internal => return Err(e),
            Err(_) if with_design && d.html.is_some() => {
                marks::mark_text_only(s, d.id).await;
                with_design = false;
            }
            Err(_) => {
                // Whoever asks next is told at once.
                s.reading.recent.clear();
                return Err(marks::mark_unreadable(s, d.id).await);
            }
        }
    }
}

fn render(s: &Session, d: &Decoded, with_images: bool, with_design: bool) -> Rendered {
    let boxes = match d.pieces.as_slice() {
        // What is true of the piece is true of the message, and said next to the sender.
        [] | [Piece::Protected { .. } | Piece::Loose(_)] => None,
        _ => Some(boxes(d)),
    };
    let design = boxes.as_deref().or(d.html.as_deref());
    let mut text = d.text.as_deref().map(Cow::Borrowed);
    if !with_design && text.as_ref().is_none_or(|t| t.trim().is_empty()) {
        text = design.map(|html| pr_mime::html_to_text(html).into());
    }
    let html = design.filter(|_| with_design);
    marks::trip("render", html.unwrap_or_default().as_bytes());
    marks::trip("text", text.as_deref().unwrap_or_default().as_bytes());
    let key = s.reading.web.key();
    pr_mime::render(&RenderInput {
        message_id: d.id,
        subject: d.subject(),
        text: text.as_deref(),
        html,
        parts: &d.parts,
        resource_base: &s.options.resource_base,
        images: with_images.then_some(ImageKey(&key)),
        encrypted: d.is_private(),
    })
}

/// A text of which only parts are signed or encrypted. Each piece says what it is, so that nobody takes
/// what was added on the way for the words of the one who signed.
fn boxes(d: &Decoded) -> String {
    let mut html = String::new();
    for piece in &d.pieces {
        let (label, text) = match piece {
            Piece::Loose(text) => (
                "Not signed or encrypted. Anybody could have added this:".to_owned(),
                text.as_str(),
            ),
            Piece::Protected { text, security } => (state(security), text.as_str()),
            Piece::Closed => (
                "This part is encrypted. You find it among the attachments.".to_owned(),
                "",
            ),
        };
        html.push_str("<div style=\"border:1px solid;border-radius:6px;padding:8px;margin:12px 0\"><div style=\"font-size:small;font-weight:bold\">");
        html.push_str(&pr_mime::text_to_html(&label));
        html.push_str("</div>");
        html.push_str(&pr_mime::text_to_html(text.trim_matches(['\r', '\n'])));
        html.push_str("</div>");
    }
    html
}

fn state(s: &Security) -> String {
    let signer = s.signer.as_deref().unwrap_or("somebody unknown");
    let signed = match s.signature {
        SignatureState::None => None,
        SignatureState::Trusted | SignatureState::Valid => Some(format!("signed by {signer}")),
        SignatureState::Mismatch => Some(format!("signed by {signer}, who is not the sender")),
        SignatureState::Invalid => Some("signed, but changed afterwards".to_owned()),
        SignatureState::UnknownKey => Some("signed with a key that is not known".to_owned()),
    };
    match (s.encrypted, signed) {
        (true, Some(signed)) => format!("Encrypted, and {signed}:"),
        (true, None) => "Encrypted, but not signed:".to_owned(),
        (false, Some(signed)) => format!(
            "{}{}:",
            signed.get(..1).unwrap_or_default().to_uppercase(),
            signed.get(1..).unwrap_or_default()
        ),
        (false, None) => "Not signed or encrypted:".to_owned(),
    }
}

/// `used` are the parts that are shown in the text.
async fn attachments(s: &Arc<Session>, d: &Decoded, used: &[String]) -> Result<Vec<Attachment>> {
    let all_here = d.whole.is_some() || s.store.raw(d.id).await?.is_some();
    let base = &s.options.resource_base;
    let mut out: Vec<Attachment> = attachments::of(d, used)
        .map(|(p, inline)| attachments::describe(base, d.id, p, inline))
        .collect();
    for (n, a) in out.iter_mut().enumerate() {
        a.local = all_here
            || d.is_closed_block(&a.part)
            || n < LOOK_UP && s.store.part(d.id, &a.part).await?.is_some();
    }
    Ok(out)
}
