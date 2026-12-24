//! Messages this device has before any server does: written here, or taken out of a drop box.
//!
//! One that is to be uploaded is a row with the trait `LOCAL` and an operation [`Intent::Append`];
//! the operation says in which mailbox it is seen. While it is in the outbox it has the trait
//! `OUTBOX` and is in no mailbox, only in its conversation, and with `SILENT` not even there. When the
//! server has it, the row lives on as an ordinary one: the upload tells us its address, or sync
//! recognises it.

use crate::Store;
use crate::content::{Owner, RAW};
use crate::db::{Commit, Lane};
use crate::fault::{Fault, Res};
use crate::message::{IncomingMessage, traits};
use crate::overlay::Intent;
use crate::rows::Spot;
use crate::schema;
use crate::work::Work;
use pr_types::{
    AccountId, Error, ErrorKind, Flags, MailboxRole, MessageId, RemoteRef, Result, Timestamp,
};
use rusqlite::params;
use std::collections::BTreeSet;

/// Where a message goes that was written here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Written {
    /// In the outbox: seen in its conversation, but in no mailbox.
    Outbox {
        /// Not even there, unless something goes wrong.
        silent: bool,
    },
    /// Into this mailbox, here and on the server.
    Into(i64),
    /// Into this mailbox, but it must not be uploaded.
    Private(i64),
}

impl Work<'_> {
    /// Store a message that was written here. Its raw form has to be in `m.raw`, and it needs a
    /// Message-ID that no other version of it has.
    ///
    /// `replaces` is the version before, which disappears now, and from the server as soon as this
    /// one is there. The conversation stays the same. `thread` puts a new message into a
    /// conversation; without it, its headers decide.
    pub fn write_message(
        &mut self,
        account: i64,
        mut m: IncomingMessage,
        to: Written,
        replaces: Option<i64>,
        thread: Option<i64>,
    ) -> Res<i64> {
        m.tidy();
        m.flags.known = Flags::all();
        let boxes = self.boxes()?;
        let Some(info) = boxes.account(account) else {
            return Err(Error::not_found("This account no longer exists").into());
        };
        let old = replaces.map(|id| self.row(id)).transpose()?.flatten();
        let thread = old.as_ref().map(|o| o.thread).or(thread);
        let drop_box = info.caps.drop_box;
        let mut spot = Spot::default();
        let more = match to {
            Written::Outbox { silent } => {
                let silent = if silent { traits::SILENT } else { 0 };
                traits::LOCAL | traits::OURS | traits::UNDESCRIBED | traits::OUTBOX | silent
            }
            Written::Into(mailbox) | Written::Private(mailbox) if drop_box => {
                // There is no server that could know better.
                spot.boxes.insert(mailbox);
                traits::OURS
            }
            Written::Into(_) | Written::Private(_) => {
                traits::LOCAL | traits::OURS | traits::UNDESCRIBED
            }
        };
        let id = self.insert(account, m, &spot, more, thread)?;
        let upload = match to {
            Written::Into(mailbox) | Written::Private(mailbox) if !drop_box => {
                Some(self.add_op(account, id, &Intent::Append { to: mailbox }, None)?)
            }
            _ => None,
        };
        if let (Some(op), Written::Private(_)) = (upload, to) {
            self.conn
                .prepare_cached("UPDATE op SET parked = 2 WHERE id = ?1")?
                .execute([op])?;
        }
        if let Some(old) = old {
            self.replace(old.id, upload)?;
        }
        self.stale(id);
        Ok(id)
    }

    /// A newer version has taken the place of this message.
    fn replace(&mut self, old: i64, upload: Option<i64>) -> Res<()> {
        let Some(row) = self.row(old)? else {
            return Ok(());
        };
        let queued = self.queued(old)?;
        let unsent = queued
            .iter()
            .find(|q| matches!(q.intent, Intent::Append { .. }) && !q.committed());
        let never_there = row.has(traits::LOCAL) && queued.iter().all(|q| !q.committed());
        let Some(upload) = upload.filter(|_| !never_there) else {
            // What this one was to replace is now replaced by the newest.
            if let (Some(up), Some(before)) = (upload, unsent.and_then(|q| q.replaces)) {
                self.set_replaces(up, before)?;
            }
            return if never_there || row.loose {
                self.purge(old)
            } else {
                self.delete_for_good(&row, None)
            };
        };
        for q in queued.iter().filter(|q| !q.committed()) {
            self.drop_op(q.id)?;
        }
        self.set_replaces(upload, old)?;
        self.add_op(row.account, old, &Intent::Replaced, None)?;
        self.stale(old);
        Ok(())
    }

    fn set_replaces(&mut self, upload: i64, old: i64) -> Res<()> {
        self.conn
            .prepare_cached("UPDATE op SET replaces = ?2 WHERE id = ?1")?
            .execute([upload, old])?;
        Ok(())
    }

    /// The message has been sent, and its copy goes into Sent, here and on the server. Not needed
    /// if the server files it on its own: then sync finds the copy, and it takes over this row.
    /// Returns whether that has happened already.
    pub fn file_in_sent(&mut self, id: i64) -> Res<bool> {
        let Some(row) = self.row(id)? else {
            return Err(Error::not_found("This message no longer exists").into());
        };
        if !row.has(traits::OUTBOX) {
            return Ok(true);
        }
        let sent = match self.ensure_role(row.account, MailboxRole::Sent) {
            // The server has no Sent and lets nobody create it. The user has to find the message somewhere.
            Err(Fault::App(e)) if e.kind == ErrorKind::Unsupported => {
                let boxes = self.boxes()?;
                let role = |r| boxes.account(row.account).and_then(|a| a.role(r));
                [MailboxRole::Archive, MailboxRole::Inbox]
                    .into_iter()
                    .find_map(role)
                    .ok_or(e)?
            }
            other => other?,
        };
        self.conn
            .prepare_cached("UPDATE message SET traits = traits & ~?2 WHERE id = ?1")?
            .execute([id, traits::OUTBOX])?;
        if self.boxes()?.is_drop_box(row.account) {
            self.conn
                .prepare_cached("UPDATE message SET traits = traits & ~?2 WHERE id = ?1")?
                .execute([id, traits::LOCAL])?;
            self.set_places(&row, &BTreeSet::from([sent]))?;
        } else {
            self.add_op(row.account, id, &Intent::Append { to: sent }, None)?;
        }
        self.stale(id);
        self.touch(row.thread);
        Ok(false)
    }
}

impl Store {
    /// Messages of a drop box that have been safely on this disk since `since` or longer, so that they
    /// can be deleted from the server ([`pr_types::RemoteOp::Discard`]). When they were written does
    /// not matter: the days that the user has chosen are for other devices to fetch them, too. Report
    /// success with [`Store::discarded`].
    pub async fn discardable(
        &self,
        account: AccountId,
        since: Timestamp,
        limit: u32,
    ) -> Result<Vec<(MessageId, RemoteRef)>> {
        // Writing is what makes the commits before this one durable as well. Among them are the ones
        // that say to which messages the files belong.
        self.write(Lane::Normal, Commit::Durable, move |w| {
            if !w.boxes()?.is_drop_box(account.0) {
                return Ok(Vec::new());
            }
            let found = w
                .conn
                .prepare_cached(
                    "SELECT m.id, m.remote_id FROM message m INDEXED BY message_received
                     WHERE m.account_id = ?1 AND m.remote_id IS NOT NULL AND m.loose = 0
                       AND EXISTS (SELECT 1 FROM file_ref r JOIN file f ON f.id = r.file_id
                                   WHERE r.owner = ?3 AND r.owner_id = m.id AND r.part = ?4
                                     AND f.durable = 1 AND f.stored_at <= ?2)
                     ORDER BY m.received_at LIMIT ?5",
                )?
                .query_map(
                    params![account.0, since, Owner::Message as i64, RAW, limit],
                    |r| Ok((MessageId(r.get(0)?), RemoteRef::Id(r.get(1)?))),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if !found.is_empty() {
                let now = w.now;
                schema::set_meta(w.conn, "discard", now)?;
            }
            Ok(found)
        })
        .await
    }

    /// These messages are not on the server any more. From now on this device has the only copy.
    pub async fn discarded(&self, ids: Vec<MessageId>) -> Result<()> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            for id in ids {
                w.conn
                    .prepare_cached("UPDATE message SET remote_id = NULL, loose = 1 WHERE id = ?1 AND loose = 0")?
                    .execute([id.0])?;
            }
            Ok(())
        })
        .await
    }
}
