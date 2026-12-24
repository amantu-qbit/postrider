//! Read receipts (RFC 8098).

use super::encode::{message_id, wire_address};
use super::{Automatic, Entity, IntoStream, OutgoingHeaders};
use pr_types::{Address, MessageHeaders, Result, Timestamp};

/// Who confirms what.
#[derive(Debug, Clone, Copy)]
pub struct ReadReceipt<'a> {
    /// The message that was read.
    pub original: &'a MessageHeaders,
    /// The address it was sent to, which is also the sender of the receipt.
    pub me: &'a Address,
    /// When it was read.
    pub date: Timestamp,
    /// Sent because of a setting. Otherwise the user agreed to this one. Written by the program it is
    /// either way.
    pub automatic: bool,
}

/// Builds a read receipt. `None` if nobody asked for one, or more than one address did, which
/// RFC 8098 leaves to the user to sort out.
pub fn read_receipt(receipt: &ReadReceipt<'_>) -> Result<Option<(OutgoingHeaders, Entity)>> {
    let original = receipt.original;
    let [to] = original.disposition_notification_to.as_slice() else {
        return Ok(None);
    };
    let mut headers = OutgoingHeaders::new(receipt.me.clone(), receipt.date);
    headers.to = vec![to.clone()];
    headers.subject = format!("Read: {}", original.subject).trim_end().to_owned();
    headers.automatic = Automatic::Replied;
    headers.answer(original);

    let text =
        "The message was displayed. There is no guarantee that it has been read or understood.\n";
    let mode = if receipt.automatic {
        "automatic-action/MDN-sent-automatically"
    } else {
        "manual-action/MDN-sent-manually"
    };
    let mut report = format!(
        "Final-Recipient: rfc822;{}\r\n",
        wire_address(&receipt.me.email, true)?
    );
    if let Some(id) = original.message_id.as_deref().and_then(message_id) {
        report.push_str(&format!("Original-Message-ID: {id}\r\n"));
    }
    report.push_str(&format!("Disposition: {mode}; displayed\r\n"));
    let parts = vec![
        Entity::text("text/plain; charset=utf-8", text),
        Entity {
            header: "Content-Type: message/disposition-notification\r\n".to_owned(),
            body: report.into_stream(),
        },
    ];
    let params = [("report-type", "disposition-notification")];
    Ok(Some((headers, Entity::multipart("report", &params, parts))))
}
