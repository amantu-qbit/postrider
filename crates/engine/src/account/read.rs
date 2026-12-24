//! Reading what strangers wrote. Everything in here runs through [`compute`](crate::compute).

use bytes::Bytes;
use pr_store::{BodyText, StoredMessage};
use pr_types::{HeaderData, MessageHeaders, RemoteContent, RemotePart};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The text of a message and what else came to light with it.
#[derive(Debug, Default)]
pub(crate) struct Reading {
    pub body: BodyText,
    /// Beginning of the text.
    pub preview: Option<String>,
    /// The structure, if the complete message was there to look at.
    pub parts: Option<Vec<RemotePart>>,
    /// All headers, likewise.
    pub headers: Option<MessageHeaders>,
}

/// `None` if a mistake of ours made it panic. The panic hook says where.
pub(crate) fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).ok()
}

pub(crate) fn headers(h: &HeaderData) -> MessageHeaders {
    match h {
        HeaderData::Raw(raw) => pr_mime::parse_headers(raw),
        HeaderData::Parsed(h) => (**h).clone(),
    }
}

/// `parts` is what is known about the structure.
pub(crate) fn content(parts: &[RemotePart], content: &RemoteContent) -> Reading {
    let mut out = Reading::default();
    out.body = match content {
        RemoteContent::Raw(raw) => {
            let p = pr_mime::parse_message(raw);
            (out.parts, out.headers) = (Some(p.parts), Some(p.headers));
            body(p.body)
        }
        RemoteContent::Encoded(data) if parts.is_empty() => {
            // The server told us the structure only now.
            let found: Vec<RemotePart> = data.iter().map(|d| d.part.clone()).collect();
            body(pr_mime::assemble(&found, data))
        }
        RemoteContent::Encoded(data) => body(pr_mime::assemble(parts, data)),
        RemoteContent::Decoded {
            text,
            html,
            calendar,
        } => BodyText {
            text: text.clone(),
            html: html.clone(),
            calendar: calendar.clone(),
            truncated: false,
        },
    };
    let preview = pr_mime::snippet(out.body.text.as_deref(), out.body.html.as_deref());
    out.preview = Some(preview).filter(|p| !p.is_empty());
    out
}

fn body(b: pr_mime::Body) -> BodyText {
    BodyText {
        text: b.text,
        html: b.html,
        calendar: b.calendar,
        truncated: b.truncated,
    }
}

/// A complete message is kept as it is where nobody else has it, and where a signature or encryption
/// depends on every byte.
pub(crate) fn raw_to_keep(content: &RemoteContent, only_copy: bool) -> Option<Bytes> {
    let RemoteContent::Raw(raw) = content else {
        return None;
    };
    let protected = || guarded(|| is_protected(&pr_mime::parse_headers(raw), &[])).unwrap_or(true);
    (only_copy || protected()).then(|| raw.clone())
}

/// Signed or encrypted, as far as headers and structure tell.
pub(crate) fn is_protected(headers: &MessageHeaders, parts: &[RemotePart]) -> bool {
    let outer = headers.content_type.as_deref().unwrap_or_default();
    let is = |mime: &str| {
        matches!(
            mime,
            "application/pkcs7-mime"
                | "application/x-pkcs7-mime"
                | "application/pkcs7-signature"
                | "application/x-pkcs7-signature"
                | "application/pgp-encrypted"
                | "application/pgp-signature"
        )
    };
    matches!(outer, "multipart/signed" | "multipart/encrypted")
        || is(outer)
        || parts.iter().any(|p| is(&p.mime))
}

/// Whether only the complete message will do.
pub(super) fn needs_raw(m: &StoredMessage) -> bool {
    is_protected(&m.headers, &m.parts)
}
