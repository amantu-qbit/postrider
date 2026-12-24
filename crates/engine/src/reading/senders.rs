//! Decisions of the user about senders.

use crate::session::Session;
use pr_types::api::{AppEvent, BlockSenderReq, SenderEntry, TrustSenderReq};
use pr_types::{Error, Result};

/// `senders.trust`
pub(super) async fn trust(s: &Session, req: TrustSenderReq) -> Result<()> {
    s.store
        .allow_images(checked(&req.sender)?, req.allow_images)
        .await?;
    s.send(AppEvent::ContactsChanged);
    Ok(())
}

/// `senders.block`
pub(super) async fn block(s: &Session, req: BlockSenderReq) -> Result<()> {
    s.store
        .block_sender(checked(&req.sender)?, req.blocked)
        .await?;
    s.send(AppEvent::ContactsChanged);
    Ok(())
}

/// `senders.list`
pub(super) async fn list(s: &Session) -> Result<Vec<SenderEntry>> {
    s.store.sender_decisions().await
}

/// An address, or `@domain` for everybody there.
fn checked(sender: &str) -> Result<&str> {
    let sender = sender.trim();
    let is_fine = match sender.strip_prefix('@') {
        Some(domain) => {
            !domain.contains('@') && pr_mime::wire_address(&format!("x{sender}"), true).is_ok()
        }
        // Whatever stands before the `@` in a message is accepted here, or nobody could block it.
        None => pr_mime::wire_address(sender, true).is_ok(),
    };
    if is_fine {
        Ok(sender)
    } else {
        Err(Error::invalid("This is not an address"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_or_a_domain() {
        for good in [
            "anna@example.org",
            " anna@example.org ",
            "@example.org",
            "jörg@example.org",
            "a+b@münchen.example",
            "a b@example.org",
        ] {
            assert_eq!(checked(good).unwrap(), good.trim(), "{good}");
        }
        for bad in [
            "",
            "@",
            "anna",
            "anna@",
            "@@example.org",
            "a@b@c d",
            "<a@b.example>",
            "a@b.example\nc",
        ] {
            assert!(checked(bad).is_err(), "{bad}");
        }
    }
}
