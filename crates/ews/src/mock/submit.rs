//! Sending: who gets a message is written in its header, and nowhere else.

use super::Sent;
use super::message;
use super::reply::{Refused, refuse};
use super::state::{FolderId, New, UserId, World};
use bytes::Bytes;
use pr_types::Address;

/// Delivers a message. A copy is kept if there is a folder for it, `Some(None)` being the usual one.
pub(super) fn send(
    world: &mut World,
    user: UserId,
    raw: Bytes,
    copy: Option<Option<FolderId>>,
) -> Result<(), Refused> {
    if raw.len() > world.quirks.max_message_size {
        return refuse(
            "ErrorMessageSizeExceeded",
            "The message exceeds the maximum supported size.",
        );
    }
    let headers = pr_mime::parse_headers(&raw);
    let mut to: Vec<String> = Vec::new();
    for address in headers.to.iter().chain(&headers.cc).chain(&headers.bcc) {
        if !address.email.contains('@') || address.email.contains([' ', ',', ';', '<', '>']) {
            return refuse(
                "ErrorInvalidRecipients",
                "At least one recipient is not valid.",
            );
        }
        if !to
            .iter()
            .any(|known| known.eq_ignore_ascii_case(&address.email))
        {
            to.push(address.email.clone());
        }
    }
    if to.is_empty() {
        return refuse(
            "ErrorInvalidRecipients",
            "At least one recipient is not valid.",
        );
    }
    let sender = world.users[user].address.clone();
    let mut raw = raw;
    match headers.from.first() {
        Some(from) if from.email.eq_ignore_ascii_case(&sender) => {}
        Some(from) if !world.users[user].owns(&from.email) => {
            return refuse(
                "ErrorSendAsDenied",
                "The user account which was used to submit this request does not have the right to send mail on \
                 behalf of the specified sending account.",
            );
        }
        // Another address of the same user, or none at all. Exchange sends from the main one.
        from => {
            raw = message::sent_from(
                &raw,
                &Address::new(from.and_then(|a| a.name.as_deref()), &sender),
            )
        }
    }

    let outgoing = message::outgoing(&raw);
    for address in &to {
        // Everybody else is somewhere in the world, where this server cannot follow.
        if let Some(recipient) = world.user_by_address(address)
            && !world.users[recipient].full
        {
            world.deliver(recipient, outgoing.clone());
        }
    }
    world.sent.push(Sent {
        from: sender,
        to,
        raw: outgoing,
    });
    if let Some(folder) = copy {
        let folder = folder.or(world.users[user].folder("sentitems"));
        let missing = || {
            Refused::new(
                "ErrorSavedItemFolderNotFound",
                "There is no folder for sent items.",
            )
        };
        let received = world.now();
        let new = New {
            raw,
            received,
            read: true,
            draft: false,
            own: true,
        };
        world.add_item(user, folder.ok_or_else(missing)?, new);
    }
    Ok(())
}
