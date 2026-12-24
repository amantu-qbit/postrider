//! Sending, and arriving at the other users.
//!
//! The recipients come from the message itself and nowhere else.

use super::reply::{Refused, refuse};
use super::state::{File, NewMessage, UserId, World};
use super::{Sent, mime};
use bytes::Bytes;
use pr_types::Address;

pub(super) fn send(
    w: &mut World,
    user: UserId,
    raw: &Bytes,
    bcc: &[Address],
    files: &[File],
) -> Result<(), Refused> {
    let headers = pr_mime::parse_headers(raw);
    let from = headers
        .from
        .first()
        .map(|a| a.email.clone())
        .unwrap_or_default();
    if w.user_by_address(&from) != Some(user) {
        return refuse(
            403,
            "ErrorSendAsDenied",
            "The user account does not have the right to send as this mailbox.",
        );
    }
    let named = [&headers.to[..], &headers.cc[..], bcc].concat();
    let mut to: Vec<String> = Vec::new();
    for a in named {
        if !to.contains(&a.email) {
            to.push(a.email);
        }
    }
    if to.is_empty() {
        return refuse(
            400,
            "ErrorInvalidRecipients",
            "At least one recipient isn't valid.",
        );
    }
    if to.len() > 500 {
        return refuse(400, "ErrorTooManyRecipients", "Too many recipients.");
    }
    let out = mime::outgoing(raw, files);
    if out.len() > 35 * 1024 * 1024 {
        return refuse(
            413,
            "ErrorMessageSizeExceeded",
            "The message exceeds the maximum supported size.",
        );
    }
    let now = w.now();
    for address in &to {
        if let Some(target) = w.user_by_address(address)
            && let Some(inbox) = w.users[target].folder("inbox")
        {
            w.add_message(target, inbox, NewMessage::received(out.clone(), now));
        }
    }
    w.sent.push(Sent { from, to, raw: out });
    Ok(())
}
