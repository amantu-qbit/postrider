//! Mail that the user brings along in files.

use crate::db::{Commit, Lane};
use crate::fault::damaged;
use crate::message::IncomingMessage;
use crate::rows::Spot;
use crate::schema;
use crate::work::id_hash;
use crate::{Changes, Store};
use pr_types::{Error, MailboxId, Result};
use rusqlite::OptionalExtension;

impl Store {
    /// Whether the user sees a message with this Message-ID in a mailbox, as far as this device knows.
    pub async fn has_message(&self, mailbox: MailboxId, message_id: String) -> Result<bool> {
        self.read(Lane::Normal, move |c| {
            let account: Option<i64> = c
                .prepare_cached("SELECT account_id FROM mailbox WHERE id = ?1")?
                .query_row([mailbox.0], |r| r.get(0))
                .optional()?;
            let Some(account) = account else {
                return Ok(false);
            };
            let key: Option<Vec<u8>> = schema::meta(c, "hash_key")?;
            let key = key.and_then(|k| k.try_into().ok()).ok_or_else(damaged)?;
            let mid = id_hash(&key, account, &message_id);
            Ok(c.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM message m JOIN message_mailbox p ON p.message_id = m.id
                               WHERE m.mid = ?1 AND p.mailbox_id = ?2 AND p.state & 2)",
            )?
            .query_row([mid, mailbox.0], |r| r.get(0))?)
        })
        .await
    }

    /// Put a message into a mailbox of a drop box. No server has it, so all of it has to be in `m.raw`. Where `m`
    /// says that it is does not count.
    pub async fn import_message(
        &self,
        mailbox: MailboxId,
        mut m: IncomingMessage,
    ) -> Result<Changes> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let boxes = w.boxes()?;
            let place = boxes.get(mailbox.0).filter(|b| !b.gone && b.selectable);
            let account = place
                .map(|b| b.account)
                .ok_or_else(|| Error::not_found("This folder no longer exists"))?;
            if !boxes.is_drop_box(account) {
                return Err(Error::invalid("The mail of this account is on its server").into());
            }
            m.tidy();
            let mut spot = Spot::default();
            spot.boxes.insert(mailbox.0);
            let id = w.insert(account, m, &spot, 0, None)?;
            w.stale(id);
            w.take_changes()
        })
        .await
    }
}
