//! Messages as rows: where they are, and how truth and intent combine into what is shown.
//!
//! `message_mailbox.state` says who thinks that a message is in a mailbox: the server (bit 0), the
//! user (bit 1), or both. Code that learns something from the server changes bit 0 and
//! `remote_flags`; code that acts for the user queues an operation. Both call [`Work::stale`], and
//! [`Work::overlay`] computes the user's side once at the end of the transaction. What the server
//! cannot store is ours alone: flags outside `known_flags`, and mailboxes that exist only here. For
//! those the user's wish is the truth, and nothing is queued.
//!
//! # Rows without an address
//!
//! A message is found on the server by its address, `remote_id` or a uid. Rows outlive addresses.
//! One that has none (`loose = 1`) is
//!
//! * *waiting* (`waiting` is set): it should be in the mailbox `box_id`, because we moved it there or
//!   the mailbox was renumbered, but we do not know its new address. It stays visible.
//! * *lost* (`gone_at` is set): the server does not have it any more where it was. It may turn up
//!   somewhere else, so it keeps everything we know about it, but is invisible.
//! * only here (trait `LOCAL`): written on this device and not uploaded yet.
//!
//! When sync reports a message under an address we do not know, one of these may be its row; see
//! `Work::recognise`. The other way round, a row that has just been lost may have a successor
//! already, because the arrival was noticed before the departure; see [`Work::lose_address`].

use crate::Store;
use crate::content::{BodyText, Owner, RAW, read_detail, state};
use crate::db::Lane;
use crate::fault::Res;
use crate::files::NewFile;
use crate::message::{Columns, Detail, IncomingMessage, Links, traits};
use crate::overlay::{Intent, Op, State, fold, relocate};
use crate::people;
use crate::roles::category_number;
use crate::threads::{Facets, is_own_copy};
use crate::work::{Boxes, Home, Work, flags};
use pr_types::{
    AccountId, Error, Flags, MailboxRole, MessageHeaders, MessageId, RemoteFlags, RemotePart,
    RemoteRef, Result, ThreadId, Timestamp,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeSet;

const REMOTE: i64 = 1;
const LOCAL: i64 = 2;
/// Rows that are compared with a message to find out whether it is one of them. There is only more
/// than one if somebody sends the same message again and again.
const MAX_LOOKALIKES: u32 = 50;

/// The part of a message that sync, the queue and actions work with.
#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub id: i64,
    pub account: i64,
    pub thread: i64,
    pub remote_id: Option<String>,
    /// The mailbox whose numbering the uid belongs to.
    pub uid: Option<(i64, u32)>,
    pub loose: bool,
    /// Tick since when it is waiting, and the mailbox in which it is expected.
    pub waiting: Option<(i64, i64)>,
    pub gone_at: Option<Timestamp>,
    pub seen: i64,
    pub global_id: Option<String>,
    pub revision: Option<String>,
    pub mid: Option<i64>,
    pub match_key: i64,
    pub date: Timestamp,
    pub size: i64,
    pub known: Flags,
    pub remote_flags: Flags,
    pub flags: Flags,
    pub traits: i64,
    /// Mailboxes and who thinks that it is there.
    pub places: Vec<(i64, i64)>,
}

impl Row {
    /// What the server said.
    pub fn truth(&self) -> State {
        State {
            flags: self.remote_flags,
            at: self.side(REMOTE),
        }
    }
    /// What the user sees.
    pub fn shown(&self) -> State {
        State {
            flags: self.flags,
            at: self.side(LOCAL),
        }
    }
    fn side(&self, bit: i64) -> BTreeSet<i64> {
        self.places
            .iter()
            .filter(|(_, s)| s & bit != 0)
            .map(|(m, _)| *m)
            .collect()
    }
    /// It is in a mailbox, whether or not we know its address there.
    pub fn exists(&self) -> bool {
        self.gone_at.is_none() && !self.has(traits::LOCAL)
    }
    pub fn has(&self, trait_: i64) -> bool {
        self.traits & trait_ != 0
    }
    /// Its address, if it has a valid one.
    pub fn address(&self, boxes: &Boxes) -> Option<RemoteRef> {
        if self.loose {
            return None;
        }
        if let Some(id) = &self.remote_id {
            return Some(RemoteRef::Id(id.clone()));
        }
        let (mailbox, uid) = self.uid?;
        let b = boxes.get(mailbox)?;
        Some(RemoteRef::Uid {
            mailbox: b.remote_id.clone(),
            uidvalidity: b.uidvalidity?,
            uid,
        })
    }
}

/// What tells a message that was moved from one that was written anew.
pub(crate) struct Sighting<'a> {
    pub global_id: Option<&'a str>,
    pub size: i64,
    pub received_at: Timestamp,
    /// The `Date` that whoever wrote it has put in, unless the server is one that writes its own.
    pub written: Option<Timestamp>,
    pub at: &'a BTreeSet<i64>,
}

impl<'a> Sighting<'a> {
    pub fn of(m: &'a IncomingMessage, spot: &'a Spot) -> Self {
        let size = i64::try_from(m.size).unwrap_or(i64::MAX);
        let written = m.headers.date.filter(|_| m.revision.is_none());
        Self {
            global_id: m.global_id.as_deref(),
            size,
            received_at: m.received_at,
            written,
            at: &spot.boxes,
        }
    }
}

/// Where the server says a message is.
#[derive(Debug, Clone, Default)]
pub(crate) struct Spot {
    pub remote_id: Option<String>,
    /// The mailbox whose numbering the uid belongs to, which is also in `boxes`.
    pub uid: Option<(i64, u32)>,
    pub boxes: BTreeSet<i64>,
    /// A sync has said so. None overlaps with an operation, so it knows what has become of them.
    pub by_sync: bool,
}

/// What the engine needs to know to fetch something from the server for a message.
#[derive(Debug, Clone)]
pub struct StoredMessage {
    /// Local id.
    pub id: MessageId,
    /// Its conversation.
    pub thread_id: ThreadId,
    /// Its account.
    pub account_id: AccountId,
    /// Address on the server. `None` while it is not known, for example right after a move.
    pub r#ref: Option<RemoteRef>,
    /// When the server received it.
    pub received_at: Timestamp,
    /// Size in bytes, 0 if unknown.
    pub size: u64,
    /// Flags as the user sees them.
    pub flags: Flags,
    /// Parsed headers.
    pub headers: MessageHeaders,
    /// MIME structure, empty if it is not known yet.
    pub parts: Vec<RemotePart>,
    /// The text is on this device.
    pub body_ready: bool,
    /// What [`Store::set_inner_subject`](crate::Store::set_inner_subject) has noted. Only for this device.
    pub inner_subject: Option<String>,
}

impl StoredMessage {
    pub(crate) fn load(c: &Connection, id: i64) -> Res<Option<Self>> {
        let row = c
            .prepare_cached(
                "SELECT m.account_id, m.thread_id, m.received_at, m.size, m.flags, m.body, m.loose, m.remote_id,
                        b.remote_id, b.uidvalidity, m.uid, m.inner_subject
                 FROM message m LEFT JOIN mailbox b ON b.id = m.box_id WHERE m.id = ?1",
            )?
            .query_row([id], |r| {
                let at = match (r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?) {
                    (true, ..) => None,
                    (_, Some(id), ..) => Some(RemoteRef::Id(id)),
                    (_, _, Some(mailbox), Some(uidvalidity), Some(uid)) => {
                        Some(RemoteRef::Uid { mailbox, uidvalidity, uid })
                    }
                    _ => None,
                };
                Ok(Self {
                    id: MessageId(id),
                    thread_id: ThreadId(r.get(1)?),
                    account_id: AccountId(r.get(0)?),
                    r#ref: at,
                    received_at: r.get(2)?,
                    size: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                    flags: flags(r.get(4)?),
                    headers: MessageHeaders::default(),
                    parts: Vec::new(),
                    body_ready: matches!(r.get(5)?, state::STORED | state::KEPT),
                    inner_subject: r.get(11)?,
                })
            })
            .optional()?;
        let Some(mut m) = row else { return Ok(None) };
        let detail = read_detail(c, id)?.unwrap_or_default();
        (m.headers, m.parts) = (detail.headers, detail.parts);
        Ok(Some(m))
    }
}

impl Store {
    /// Where a message is on the server, and what is known about it.
    pub async fn message(&self, id: MessageId) -> Result<StoredMessage> {
        self.read(Lane::Urgent, move |c| {
            StoredMessage::load(c, id.0)?
                .ok_or_else(|| Error::not_found("This message no longer exists").into())
        })
        .await
    }

    /// The local ids of messages by their address on the server, in the order of `refs`.
    pub async fn resolve(
        &self,
        account: AccountId,
        refs: Vec<RemoteRef>,
    ) -> Result<Vec<Option<MessageId>>> {
        self.read(Lane::Normal, move |c| {
            refs.iter()
                .map(|r| {
                    let id: Option<i64> = match r {
                        RemoteRef::Id(id) => c
                            .prepare_cached(
                                "SELECT id FROM message WHERE account_id = ?1 AND remote_id = ?2 AND loose = 0",
                            )?
                            .query_row(params![account.0, id], |r| r.get(0))
                            .optional()?,
                        RemoteRef::Uid { mailbox, uidvalidity, uid } => c
                            .prepare_cached(
                                "SELECT m.id FROM mailbox b JOIN message m ON m.box_id = b.id
                                 WHERE b.account_id = ?1 AND b.remote_id = ?2 AND b.uidvalidity = ?3 AND m.uid = ?4",
                            )?
                            .query_row(params![account.0, mailbox, uidvalidity, uid], |r| r.get(0))
                            .optional()?,
                    };
                    Ok(id.map(MessageId))
                })
                .collect()
        })
        .await
    }
}

/// What two descriptions have in common if they are about the same message.
pub(crate) struct Identity<'a> {
    pub global_id: Option<&'a str>,
    pub key: i64,
    pub size: i64,
}

/// How sure we are that two descriptions are about the same message. Lower is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Likeness {
    /// The server says so.
    Certain,
    /// Same headers, same size.
    Equal,
    /// Same headers. Servers and gateways may add a line on the way.
    Similar,
    /// Same headers, but the server calls them two. It does the same when a mailbox has been
    /// restored from a backup.
    Doubtful,
}

impl Identity<'_> {
    pub fn likeness(&self, other: &Identity<'_>) -> Option<Likeness> {
        let ids = self.global_id.zip(other.global_id);
        match ids {
            Some((a, b)) if a == b => Some(Likeness::Certain),
            _ if self.key != other.key => None,
            Some(_) => Some(Likeness::Doubtful),
            None if self.size == other.size => Some(Likeness::Equal),
            None => Some(Likeness::Similar),
        }
    }
}

impl Row {
    pub fn identity(&self) -> Identity<'_> {
        Identity {
            global_id: self.global_id.as_deref(),
            key: self.match_key,
            size: self.size,
        }
    }
}

/// Message-ID as a number, and a number for everything that copies of a message have in common.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Keys {
    pub mid: Option<i64>,
    pub all: i64,
}

impl Work<'_> {
    pub fn row(&self, id: i64) -> Res<Option<Row>> {
        let row = self
            .conn
            .prepare_cached(
                "SELECT account_id, thread_id, remote_id, box_id, uid, loose, waiting, gone_at, seen, global_id,
                        revision, mid, match_key, date, size, known_flags, remote_flags, flags, traits
                 FROM message WHERE id = ?1",
            )?
            .query_row([id], |r| {
                let mailbox: Option<i64> = r.get(3)?;
                Ok(Row {
                    id,
                    account: r.get(0)?,
                    thread: r.get(1)?,
                    remote_id: r.get(2)?,
                    uid: mailbox.zip(r.get(4)?),
                    loose: r.get(5)?,
                    waiting: r.get::<_, Option<i64>>(6)?.zip(mailbox),
                    gone_at: r.get(7)?,
                    seen: r.get(8)?,
                    global_id: r.get(9)?,
                    revision: r.get(10)?,
                    mid: r.get(11)?,
                    match_key: r.get(12)?,
                    date: r.get(13)?,
                    size: r.get(14)?,
                    known: flags(r.get(15)?),
                    remote_flags: flags(r.get(16)?),
                    flags: flags(r.get(17)?),
                    traits: r.get(18)?,
                    places: Vec::new(),
                })
            })
            .optional()?;
        let Some(mut row) = row else { return Ok(None) };
        row.places = self
            .conn
            .prepare_cached("SELECT mailbox_id, state FROM message_mailbox WHERE message_id = ?1")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(row))
    }

    /// The user's side of this message has to be computed again.
    pub fn stale(&mut self, id: i64) {
        self.stale.insert(id);
    }

    /// Something that lists show has changed.
    pub fn touch_message(&mut self, id: i64) -> Res<()> {
        let t: Option<i64> = self
            .conn
            .prepare_cached("SELECT thread_id FROM message WHERE id = ?1")?
            .query_row([id], |r| r.get(0))
            .optional()?;
        if let Some(t) = t {
            self.touch(t);
        }
        Ok(())
    }

    /// Mailboxes a message is in that the server knows nothing about.
    fn private_places(&mut self, row: &Row) -> Res<BTreeSet<i64>> {
        let boxes = self.boxes()?;
        Ok(row
            .truth()
            .at
            .into_iter()
            .filter(|m| boxes.get(*m).is_some_and(|b| b.home == Home::Here))
            .collect())
    }

    /// Write where a message is.
    pub fn set_places(&mut self, row: &Row, at: &BTreeSet<i64>) -> Res<()> {
        let old = row.truth().at;
        for m in old.difference(at) {
            // Its place in the user's view stays until the overlay has been computed.
            self.conn
                .prepare_cached("UPDATE message_mailbox SET state = state & 2 WHERE message_id = ?1 AND mailbox_id = ?2")?
                .execute([row.id, *m])?;
        }
        for m in at.difference(&old) {
            self.conn
                .prepare_cached(
                    "INSERT INTO message_mailbox(message_id, mailbox_id, state) VALUES(?1, ?2, 1)
                     ON CONFLICT DO UPDATE SET state = state | 1",
                )?
                .execute([row.id, *m])?;
        }
        self.stale(row.id);
        Ok(())
    }

    /// Take over flags as far as the server knows them.
    pub fn set_remote_flags(&mut self, row: &Row, f: RemoteFlags) -> Res<()> {
        let flags = (row.remote_flags - f.known) | (f.set & f.known);
        if flags != row.remote_flags || f.known != row.known {
            self.put_flags(row.id, f.known, flags)?;
            self.confirm(row.id)?;
        }
        Ok(())
    }

    /// Says nothing about where the message is: some flags are only noted here. See [`Work::confirm`].
    pub fn put_flags(&mut self, id: i64, known: Flags, flags: Flags) -> Res<()> {
        self.conn
            .prepare_cached("UPDATE message SET known_flags = ?2, remote_flags = ?3 WHERE id = ?1")?
            .execute(params![id, known.bits(), flags.bits()])?;
        self.stale(id);
        Ok(())
    }

    /// The server has just told something about a message, or changed it, so it is where we think it is.
    pub fn confirm(&mut self, id: i64) -> Res<()> {
        let tick = self.tick();
        self.conn
            .prepare_cached("UPDATE message SET seen = ?2 WHERE id = ?1 AND loose = 0")?
            .execute([id, tick])?;
        Ok(())
    }

    /// The server has the message here.
    pub fn settle(&mut self, row: &Row, spot: &Spot) -> Res<()> {
        let tick = self.tick();
        self.conn
            .prepare_cached(
                "UPDATE message SET remote_id = ?2, box_id = ?3, uid = ?4, loose = 0, waiting = NULL, gone_at = NULL,
                   seen = ?5, traits = traits & ~?6,
                   body = iif(body = ?7 AND (loose OR remote_id IS NOT ?2 OR box_id IS NOT ?3 OR uid IS NOT ?4), ?8, body)
                 WHERE id = ?1",
            )?
            .execute(params![
                row.id,
                spot.remote_id,
                spot.uid.map(|(m, _)| m),
                spot.uid.map(|(_, uid)| uid),
                tick,
                traits::LOCAL | traits::OUTBOX | traits::SILENT,
                // It could not be had under the old address.
                state::UNAVAILABLE,
                state::MISSING,
            ])?;
        if row.has(traits::OURS) {
            // The server has it, so its content may be pruned like any other.
            self.conn
                .prepare_cached("UPDATE message SET body = ?2 WHERE id = ?1 AND body = ?3")?
                .execute([row.id, state::STORED, state::KEPT])?;
        }
        // The server has just confirmed where it is.
        self.conn
            .prepare_cached("UPDATE op SET hold = ?2 WHERE message_id = ?1 AND hold IS NOT NULL")?
            .execute(params![row.id, spot.by_sync.then_some(0)])?;
        let mut at = self.private_places(row)?;
        at.extend(&spot.boxes);
        if spot.by_sync {
            self.copy_filed(row, &at)?;
        }
        self.set_places(row, &at)?;
        if row.has(traits::OUTBOX) {
            self.is_in_sent(row.id)
        } else {
            Ok(())
        }
    }

    /// Since `since` it should be in these mailboxes, under an address in `expected` that we do not
    /// know yet.
    pub fn wait_in(
        &mut self,
        row: &Row,
        at: &BTreeSet<i64>,
        expected: i64,
        since: i64,
        seen: i64,
    ) -> Res<()> {
        self.conn
            .prepare_cached(
                "UPDATE message SET remote_id = NULL, box_id = ?2, uid = NULL, loose = 1, waiting = ?3, gone_at = NULL,
                   seen = max(seen, ?4), traits = traits & ~?5
                 WHERE id = ?1",
            )?
            .execute([row.id, expected, since, seen, traits::LOCAL | traits::OUTBOX | traits::SILENT])?;
        self.set_places(row, at)
    }

    /// The mailboxes whose sync tells whether a message still is where we think it is. Keywords are
    /// reported by every folder, so only the folder itself can speak for it.
    pub fn speakers(&mut self, row: &Row) -> Res<Vec<i64>> {
        if row.loose {
            return Ok(Vec::new());
        }
        if let Some((mailbox, _)) = row.uid {
            return Ok(vec![mailbox]);
        }
        let boxes = self.boxes()?;
        let multi = boxes.is_multi(row.account);
        Ok(row
            .truth()
            .at
            .into_iter()
            .filter(|m| multi || boxes.is_folder(*m))
            .collect())
    }

    /// The last tick at which we knew that a message was where we think it is.
    fn last_seen(&mut self, row: &Row) -> Res<i64> {
        let mut seen = row.seen;
        for m in self.speakers(row)? {
            let of_mailbox: Option<i64> = self
                .conn
                .prepare_cached("SELECT seen FROM mailbox WHERE id = ?1")?
                .query_row([m], |r| r.get(0))
                .optional()?;
            seen = seen.max(of_mailbox.unwrap_or(0));
        }
        Ok(seen)
    }

    /// When the server received a message.
    pub fn received_at(&self, id: i64) -> Res<Timestamp> {
        Ok(self
            .conn
            .prepare_cached("SELECT received_at FROM message WHERE id = ?1")?
            .query_row([id], |r| r.get(0))?)
    }

    pub fn by_remote_id(&self, account: i64, id: &str) -> Res<Option<i64>> {
        Ok(self
            .conn
            .prepare_cached("SELECT id FROM message WHERE account_id = ?1 AND remote_id = ?2")?
            .query_row(params![account, id], |r| r.get(0))
            .optional()?)
    }

    pub fn by_uid(&self, mailbox: i64, uid: u32) -> Res<Option<i64>> {
        Ok(self
            .conn
            .prepare_cached("SELECT id FROM message WHERE box_id = ?1 AND uid = ?2")?
            .query_row(params![mailbox, uid], |r| r.get(0))
            .optional()?)
    }

    /// The server does not have the message where it was, or it did not turn up where it should.
    ///
    /// If it has turned up elsewhere already, its row takes over the new address. If we were moving
    /// it, that has worked. Otherwise it is lost until sync finds it or [`crate::Store::tidy`] gives up.
    pub fn lose_address(&mut self, id: i64) -> Res<()> {
        let Some(row) = self.row(id)? else {
            return Ok(());
        };
        let seen = self.last_seen(&row)?;
        // Tried, and the message is not where it was: that is as good as an answer.
        let moving = self.ops(id)?.into_iter().find_map(|o| match o {
            Op {
                id,
                intent: Intent::Move { from, to },
                busy: false,
                sent: Some(sent),
            } => Some((id, from, to, sent)),
            _ => None,
        });
        if let Some((op, _, to, sent)) = moving {
            self.drop_op(op)?;
            if let Some(successor) = self.successor(&row, sent, Some(&BTreeSet::from([to])))? {
                return self.take_over(id, successor);
            }
        }
        if let Some(successor) = self.successor(&row, seen, None)? {
            if let Some(other) = self.row(successor)? {
                self.copy_filed(&row, &other.truth().at)?;
            }
            return self.take_over(id, successor);
        }
        if let Some((_, from, to, sent)) = moving {
            let boxes = self.boxes()?;
            let at = boxes.with_shape(row.account, |s| relocate(&row.truth().at, from, to, s));
            // It can also be that somebody else has moved it before we tried.
            return self.wait_in(&row, &at, to, sent, seen);
        }
        self.lose(&row, seen)
    }

    /// It is in no mailbox that we know of. `seen`: when it last was.
    fn lose(&mut self, row: &Row, seen: i64) -> Res<()> {
        // `remote_id` stays: if it ever comes back, it is this message.
        self.conn
            .prepare_cached(
                "UPDATE message SET box_id = NULL, uid = NULL, loose = 1, waiting = NULL, seen = ?2,
                   gone_at = ifnull(gone_at, ?3)
                 WHERE id = ?1",
            )?
            .execute(params![row.id, seen, self.now])?;
        self.copy_moved(row.id)?;
        let at = self.private_places(row)?;
        self.set_places(row, &at)
    }

    /// Whether somebody else has written this draft anew, under the name it had: its place in Drafts is empty, and
    /// what looks like it is in Drafts under another address. A message that was only moved away and back has kept its
    /// size and its date. What was uploaded from here has the size that we have given it, until the server names one.
    ///
    /// If the server has never said where it has put our upload, another size proves nothing: some add a line to what
    /// they store. That it says it was written at another time does.
    pub fn is_rewritten(&mut self, row: &Row, now: &Sighting<'_>) -> Res<bool> {
        let is_draft = (row.flags | row.remote_flags).contains(Flags::DRAFT);
        let is_same = now.global_id.is_some() && row.global_id.as_deref() == now.global_id;
        if !is_draft || is_same {
            return Ok(false);
        }
        let boxes = self.boxes()?;
        let drafts = |m: &i64| boxes.role(*m) == Some(MailboxRole::Drafts);
        if !now.at.iter().any(drafts) || !row.loose && !row.truth().at.iter().any(drafts) {
            return Ok(false);
        }
        if self.is_written_later(row, now.written)? {
            return Ok(true);
        }
        let had_an_address = !row.loose || row.gone_at.is_some();
        let other_size = now.size != 0 && row.size != 0 && now.size != row.size;
        let is_described = !row.has(traits::LOCAL | traits::UNDESCRIBED);
        Ok(had_an_address
            && (other_size || is_described && now.received_at != self.received_at(row.id)?))
    }

    /// Whether what the server has bears another `Date` than what we know. Nobody but the author changes it.
    fn is_written_later(&mut self, row: &Row, written: Option<Timestamp>) -> Res<bool> {
        let Some(theirs) = written.filter(|_| row.revision.is_none()) else {
            return Ok(false);
        };
        let ours = self.detail(row.id)?.and_then(|d| d.headers.date);
        Ok(ours.is_some_and(|ours| ours != theirs))
    }

    /// What [`Work::is_rewritten`] has to know of another row.
    fn sighting<T>(
        &mut self,
        other: &Row,
        look: impl FnOnce(&mut Self, &Sighting<'_>) -> Res<T>,
    ) -> Res<T> {
        let (at, received_at) = (other.truth().at, self.received_at(other.id)?);
        let written = self
            .detail(other.id)?
            .and_then(|d| d.headers.date)
            .filter(|_| other.revision.is_none());
        look(
            self,
            &Sighting {
                global_id: other.global_id.as_deref(),
                size: other.size,
                received_at,
                written,
                at: &at,
            },
        )
    }

    /// The row under which a message has turned up again: one that looks the same and was made after
    /// `after`, when the message was still in its old place. With `within` it has to be in one of
    /// these mailboxes. Any row that was there before is another copy.
    pub fn successor(
        &mut self,
        row: &Row,
        after: i64,
        within: Option<&BTreeSet<i64>>,
    ) -> Res<Option<i64>> {
        // The user wanted this one deleted, not something that resembles it. See `recognise`.
        let deleting = within.is_none()
            && self
                .ops(row.id)?
                .iter()
                .any(|o| matches!(o.intent, Intent::Delete { .. }));
        let mut found = Vec::new();
        if let Some(global) = &row.global_id {
            self.conn
                .prepare_cached(
                    "SELECT id FROM message WHERE account_id = ?1 AND global_id = ?2 LIMIT ?3",
                )?
                .query_map(params![row.account, global, MAX_LOOKALIKES], |r| r.get(0))?
                .try_for_each(|id| id.map(|id| found.push(id)))?;
        }
        let (sql, key) = match row.mid {
            Some(mid) => (
                "SELECT id FROM message WHERE mid = ?1 ORDER BY id DESC LIMIT ?2",
                mid,
            ),
            None => (
                "SELECT id FROM message WHERE match_key = ?1 AND mid IS NULL ORDER BY id DESC LIMIT ?2",
                row.match_key,
            ),
        };
        self.conn
            .prepare_cached(sql)?
            .query_map([key, i64::from(MAX_LOOKALIKES)], |r| r.get(0))?
            .try_for_each(|id| id.map(|id| found.push(id)))?;
        let mut best = None;
        for id in found {
            // Without an address, it has been moved on: by us, or by somebody else.
            let young = "SELECT 1 FROM message WHERE id = ?1 AND id <> ?2 AND born > ?3
                           AND (loose = 0 OR waiting IS NOT NULL OR gone_at IS NOT NULL)";
            if !self
                .conn
                .prepare_cached(young)?
                .exists([id, row.id, after])?
            {
                continue;
            }
            let Some(other) = self.row(id)? else { continue };
            let likeness = row
                .identity()
                .likeness(&other.identity())
                .filter(|l| *l < Likeness::Doubtful);
            let here = within.is_none_or(|w| !w.is_disjoint(&other.truth().at));
            let busy = self.ops(id)?.iter().any(|o| o.busy);
            let is_another = deleting
                && (likeness == Some(Likeness::Similar) && !row.has(traits::UNDESCRIBED)
                    || self.sighting(&other, |w, s| w.is_rewritten(row, s))?);
            if let Some(l) = likeness.filter(|_| here && !busy && !is_another) {
                let this = (other.gone_at.is_some(), l, id);
                best = best.min(Some(this)).or(Some(this));
            }
        }
        Ok(best.map(|(_, _, id)| id))
    }

    /// Two rows are the same message. The older one survives with everything the user decided, and
    /// takes over the address of the other.
    pub fn take_over(&mut self, old: i64, new: i64) -> Res<()> {
        let (Some(r), Some(t)) = (self.row(old)?, self.row(new)?) else {
            return Ok(());
        };
        self.adopt_ops(old, new)?;
        for sql in [
            "UPDATE OR IGNORE action_message SET message_id = ?1 WHERE message_id = ?2",
            "UPDATE draft SET message_id = ?1 WHERE message_id = ?2",
            "UPDATE outbox SET message_id = ?1 WHERE message_id = ?2",
            "UPDATE outbox SET related = ?1 WHERE related = ?2",
            "UPDATE op SET replaces = ?1 WHERE replaces = ?2",
            "UPDATE message SET traits = traits | ((SELECT traits FROM message t WHERE t.id = ?2) & 144) WHERE id = ?1",
        ] {
            self.conn.prepare_cached(sql)?.execute([old, new])?;
        }

        let changed = r.size != t.size && !r.has(traits::LOCAL | traits::UNDESCRIBED)
            || self.sighting(&t, |w, s| w.is_rewritten(&r, s))?;
        let has_text = |body: i64| matches!(body, state::STORED | state::KEPT);
        let body = |id: i64| -> Res<i64> {
            Ok(self
                .conn
                .prepare_cached("SELECT body FROM message WHERE id = ?1")?
                .query_row([id], |r| r.get(0))?)
        };
        if changed {
            self.copy_edited(old)?;
            self.keep_replaced(old)?;
        }
        if changed || (!has_text(body(old)?) && has_text(body(new)?)) {
            self.move_content(new, old)?;
        }
        self.conn
            .prepare_cached(
                "UPDATE message SET (global_id, revision, received_at, date) =
                   (SELECT ifnull(t.global_id, message.global_id), t.revision, t.received_at, t.date
                    FROM message t WHERE t.id = ?2)
                 WHERE id = ?1",
            )?
            .execute([old, new])?;
        if r.has(traits::LOCAL | traits::UNDESCRIBED) && t.size > 0 {
            self.conn
                .prepare_cached(
                    "UPDATE message SET size = ?2, traits = traits & ~?3 WHERE id = ?1",
                )?
                .execute([old, t.size, traits::UNDESCRIBED])?;
        }
        self.join_thread_of(&r, &t)?;
        self.purge(new)?;
        let boxes = t.truth().at;
        match t.waiting {
            None if t.gone_at.is_some() => self.lose(&r, t.seen)?,
            None => {
                self.settle(
                    &r,
                    &Spot {
                        remote_id: t.remote_id.clone(),
                        uid: t.uid,
                        boxes,
                        by_sync: false,
                    },
                )?;
                // Nobody has looked since. By now it can be under yet another address.
                self.conn
                    .prepare_cached("UPDATE message SET seen = ?2 WHERE id = ?1")?
                    .execute([old, t.seen])?;
            }
            Some((since, mailbox)) => {
                let at = &self.private_places(&r)? | &boxes;
                self.wait_in(&r, &at, mailbox, since, t.seen)?;
            }
        }
        // What the server cannot store was decided for one or the other.
        let private = (r.remote_flags - t.known) | (t.remote_flags - t.known);
        self.put_flags(old, t.known, private | (t.remote_flags & t.known))
    }

    /// Give a message the text, parts, files and list columns of another one.
    fn move_content(&mut self, from: i64, to: i64) -> Res<()> {
        self.drop_content(to)?;
        for sql in [
            "UPDATE OR REPLACE message_detail SET message_id = ?1 WHERE message_id = ?2",
            "UPDATE OR REPLACE body SET message_id = ?1 WHERE message_id = ?2",
            "UPDATE OR REPLACE file_ref SET owner_id = ?1 WHERE owner = 1 AND owner_id = ?2",
            "UPDATE message SET (size, body, mid, match_key, from_name, from_email, rcpt, subject, inner_subject,
                 snippet, chips, attachments, traits) =
               (SELECT size, body, mid, match_key, from_name, from_email, rcpt, subject, inner_subject, snippet,
                  chips, attachments, (message.traits & ~3) | (t.traits & 3)
                FROM message t WHERE t.id = ?2)
             WHERE id = ?1",
        ] {
            self.conn.prepare_cached(sql)?.execute([to, from])?;
        }
        self.touch_message(to)
    }

    /// Compute what the user sees of a message from what the server said and what is queued.
    pub(crate) fn overlay(&mut self, id: i64) -> Res<()> {
        let Some(row) = self.row(id)? else {
            return Ok(());
        };
        let boxes = self.boxes()?;
        let ops = self.ops(id)?;
        let (shown, dead) =
            boxes.with_shape(row.account, |s| fold(&row.truth(), row.exists(), &ops, s));
        // As long as we do not know its address, we only suppose that the message is there.
        if row.waiting.is_none() {
            for op in dead {
                self.superseded(op)?;
            }
        }

        let mut changed = shown.flags != row.flags;
        for (m, old) in &row.places {
            let new = (old & REMOTE) | if shown.at.contains(m) { LOCAL } else { 0 };
            changed |= (old ^ new) & LOCAL != 0;
            if new == 0 {
                self.conn
                    .prepare_cached(
                        "DELETE FROM message_mailbox WHERE message_id = ?1 AND mailbox_id = ?2",
                    )?
                    .execute([id, *m])?;
            } else if new != *old {
                self.conn
                    .prepare_cached("UPDATE message_mailbox SET state = ?3 WHERE message_id = ?1 AND mailbox_id = ?2")?
                    .execute([id, *m, new])?;
            }
        }
        for m in shown
            .at
            .iter()
            .filter(|m| row.places.iter().all(|(p, _)| p != *m))
        {
            changed = true;
            self.conn
                .prepare_cached(
                    "INSERT INTO message_mailbox(message_id, mailbox_id, state) VALUES(?1, ?2, ?3)",
                )?
                .execute([id, *m, LOCAL])?;
        }
        if shown.flags != row.flags {
            self.conn
                .prepare_cached("UPDATE message SET flags = ?2 WHERE id = ?1")?
                .execute(params![id, shown.flags.bits()])?;
        }
        if changed {
            self.touch(row.thread);
            // If it was the user who has moved it, the server does not know that yet.
            let drafts = |m: &i64| boxes.role(*m) == Some(MailboxRole::Drafts);
            if row.shown().at.iter().any(drafts)
                && !shown.at.iter().chain(&row.truth().at).any(drafts)
                && !boxes.is_drop_box(row.account)
            {
                self.copy_moved(id)?;
            }
        }
        Ok(())
    }

    /// Numbers by which a message is recognised. See "Which copies are the same message" in the
    /// architecture document.
    pub fn keys(
        &self,
        account: i64,
        h: &MessageHeaders,
        received_at: Timestamp,
        size: u64,
    ) -> Keys {
        let mid = h.message_id.as_ref().map(|id| self.id_hash(account, id));
        let from = h
            .from
            .iter()
            .map(|a| a.email.to_lowercase())
            .collect::<Vec<_>>()
            .join(",");
        let date = h.date.unwrap_or(0).to_le_bytes();
        let account = account.to_le_bytes();
        let common: [&[u8]; 4] = [&account, from.as_bytes(), &date, h.subject.as_bytes()];
        let all = match &h.message_id {
            Some(id) => self.hash("message", &[&common[..], &[id.as_bytes()]].concat()),
            // The sender did not name it, so more has to agree.
            None => self.hash(
                "anonymous",
                &[
                    &common[..],
                    &[&received_at.to_le_bytes(), &size.to_le_bytes()],
                ]
                .concat(),
            ),
        };
        Keys { mid, all }
    }

    /// Store a message that we do not have yet; it has to be tidy already. It shows up where the
    /// server says it is. Without an address it exists only here, and the caller says where it goes.
    /// `thread`: its conversation, if that is known.
    pub fn insert(
        &mut self,
        account: i64,
        m: IncomingMessage,
        spot: &Spot,
        more_traits: i64,
        thread: Option<i64>,
    ) -> Res<i64> {
        let c = Columns::of(&m, self.now);
        let links = Links::of(&m.headers);
        let keys = self.keys(account, &m.headers, m.received_at, m.size);
        let facets = Facets {
            global_id: m.global_id.as_deref(),
            mid: keys.mid,
            key: keys.all,
            size: c.size,
            received_at: c.received_at,
            from: &c.from.email,
            own: is_own_copy(&*self.boxes()?, more_traits, &spot.boxes),
        };
        if facets.own && more_traits & traits::OURS == 0 {
            // What is sent from here is counted when the server has taken it.
            let h = &m.headers;
            people::was_sent_to(
                self.conn,
                h.to.iter().chain(&h.cc).chain(&h.bcc),
                c.date.min(self.now),
            )?;
        }
        let thread = match thread {
            Some(t) => t,
            None => self.thread_for(account, m.thread_key.as_deref(), &links, &facets, c.date)?,
        };
        let learned: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT category FROM contact WHERE email = ?1 AND category IS NOT NULL",
            )?
            .query_row([c.from.email.to_lowercase()], |r| r.get(0))
            .optional()?;
        let tick = self.tick();
        let known = m.flags.known;
        let flags = m.flags.set & known;
        self.conn
            .prepare_cached(
                "INSERT INTO message(account_id, thread_id, remote_id, box_id, uid, loose, born, seen, global_id, revision,
                   mid, match_key, received_at, date, size, known_flags, remote_flags, flags, traits, category,
                   from_name, from_email, rcpt, subject, snippet, chips, attachments)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16, ?17, ?18, ?19,
                   ?20, ?21, ?22, ?23, ?24, ?25)",
            )?
            .execute(params![
                account,
                thread,
                spot.remote_id,
                spot.uid.map(|(m, _)| m),
                spot.uid.map(|(_, uid)| uid),
                spot.remote_id.is_none() && spot.uid.is_none(),
                tick,
                m.global_id,
                m.revision,
                keys.mid,
                keys.all,
                c.received_at,
                c.date,
                c.size,
                known.bits(),
                flags.bits(),
                c.traits | more_traits,
                learned.unwrap_or(category_number(m.category)),
                c.from.name,
                c.from.email,
                c.rcpt,
                c.subject,
                c.snippet.unwrap_or_default(),
                c.chips,
                c.attachments,
            ])?;
        let id = self.conn.last_insert_rowid();
        for b in &spot.boxes {
            self.conn
                .prepare_cached(
                    "INSERT INTO message_mailbox(message_id, mailbox_id, state) VALUES(?1, ?2, 3)",
                )?
                .execute([id, *b])?;
        }
        if let Some(mid) = keys.mid {
            // From now on it is found by its own row.
            self.conn
                .prepare_cached("DELETE FROM thread_ref WHERE hash = ?1")?
                .execute([mid])?;
        }

        self.put_detail(
            id,
            &Detail {
                headers: m.headers,
                parts: m.parts,
            },
        )?;
        self.store_content(account, id, more_traits, m.body.as_ref(), m.raw)?;
        self.touch(thread);
        Ok(id)
    }

    fn store_content(
        &mut self,
        account: i64,
        id: i64,
        message_traits: i64,
        body: Option<&BodyText>,
        raw: Option<NewFile>,
    ) -> Res<()> {
        if let Some(b) = body {
            let only_copy =
                message_traits & traits::LOCAL != 0 || self.boxes()?.is_drop_box(account);
            self.put_body(id, b, only_copy)?;
        }
        if let Some(f) = raw {
            self.attach(Owner::Message, id, RAW, f)?;
        }
        Ok(())
    }

    /// Remove a message and everything that belongs to it.
    pub fn purge(&mut self, id: i64) -> Res<()> {
        self.touch_message(id)?;
        self.copy_deleted(id)?;
        self.detach(Owner::Message, id, None)?;
        for sql in [
            // Later answers still find their conversation.
            "INSERT OR IGNORE INTO thread_ref(hash, thread_id)
             SELECT mid, thread_id FROM message WHERE id = ?1 AND mid IS NOT NULL",
            "DELETE FROM message_mailbox WHERE message_id = ?1",
            "DELETE FROM message_detail WHERE message_id = ?1",
            "DELETE FROM body WHERE message_id = ?1",
            "DELETE FROM op WHERE message_id = ?1",
            "DELETE FROM action_message WHERE message_id = ?1",
            "UPDATE draft SET message_id = NULL WHERE message_id = ?1",
            "UPDATE outbox SET message_id = NULL WHERE message_id = ?1",
            "UPDATE op SET replaces = NULL WHERE replaces = ?1",
            "DELETE FROM message WHERE id = ?1",
        ] {
            self.conn.prepare_cached(sql)?.execute([id])?;
        }
        self.stale.remove(&id);
        Ok(())
    }

    /// Take over what a server says about a message we already have. Everything the user decided
    /// stays. `continued`: it was found under a new address.
    pub fn refresh(
        &mut self,
        row: &Row,
        mut m: IncomingMessage,
        spot: &Spot,
        continued: bool,
    ) -> Res<()> {
        let id = row.id;
        let now = Sighting::of(&m, spot);
        let rewritten = if continued {
            self.is_rewritten(row, &now)?
        } else {
            // An upload that is repeated looks for what has arrived before, and finds whatever has its Message-ID.
            row.has(traits::UNDESCRIBED)
                && (row.flags | row.remote_flags).contains(Flags::DRAFT)
                && self.is_written_later(row, now.written)?
        };
        let local = !rewritten && row.has(traits::LOCAL | traits::OUTBOX | traits::UNDESCRIBED);
        if local && m.headers.bcc.is_empty() {
            // A server that keeps what was sent through it does not know who got it in secret.
            m.headers.bcc = self.detail(id)?.map(|d| d.headers.bcc).unwrap_or_default();
        }
        let c = Columns::of(&m, self.now);
        let other_size = c.size != row.size && c.size != 0 && row.size != 0;
        let other_revision = m.revision.is_some() && m.revision != row.revision;
        // For what was written here, the server's version counts, but ours is the same text.
        let edited = rewritten
            || !local
                && if continued {
                    other_size
                } else {
                    other_revision
                };
        if edited {
            self.copy_edited(id)?;
            self.keep_replaced(id)?;
        }
        if edited || local {
            let keys = self.keys(row.account, &m.headers, m.received_at, m.size);
            let old_parts = self.detail(id)?.map(|d| d.parts).unwrap_or_default();
            if edited {
                self.drop_content(id)?;
            } else if !m.parts.is_empty() && old_parts != m.parts {
                // The server names its parts differently.
                self.detach(Owner::Message, id, None)?;
            }
            let parts_known = !m.parts.is_empty();
            let parts = if parts_known || edited {
                m.parts
            } else {
                old_parts
            };
            self.conn
                .prepare_cached(
                    "UPDATE message SET mid = ?2, match_key = ?3, size = iif(?4 = 0, size, ?4),
                       traits = (traits & ~?5) | ?6, from_name = ?7, from_email = ?8, rcpt = ?9, subject = ?10,
                       inner_subject = CASE WHEN ?12 THEN NULL
                         WHEN ?6 & 1 AND subject <> ?10 THEN ifnull(inner_subject, subject) ELSE inner_subject END,
                       snippet = ifnull(?11, iif(?12, '', snippet)), chips = iif(?13, ?14, chips),
                       attachments = iif(?13, ?15, attachments)
                     WHERE id = ?1",
                )?
                .execute(params![
                    id,
                    keys.mid,
                    keys.all,
                    c.size,
                    traits::UNDESCRIBED | if parts_known || edited { traits::OF_CONTENT } else { 0 },
                    c.traits,
                    c.from.name,
                    c.from.email,
                    c.rcpt,
                    c.subject,
                    c.snippet,
                    edited,
                    parts_known || edited,
                    c.chips,
                    c.attachments,
                ])?;
            self.put_detail(
                id,
                &Detail {
                    headers: m.headers,
                    parts,
                },
            )?;
            self.touch(row.thread);
        } else {
            self.fill_in(row, m.headers, m.parts, &c)?;
        }
        self.store_content(row.account, id, 0, m.body.as_ref(), m.raw)?;
        if self.boxes()?.is_drop_box(row.account) {
            // Where it is and how it is marked is decided here.
            self.conn
                .prepare_cached(
                    "UPDATE message SET remote_id = ?2, loose = 0 WHERE id = ?1 AND loose = 1",
                )?
                .execute(params![id, spot.remote_id])?;
            return Ok(());
        }
        self.conn
            .prepare_cached(
                "UPDATE message SET global_id = ifnull(?2, global_id), revision = ifnull(?3, revision) WHERE id = ?1
                   AND (global_id IS NOT ifnull(?2, global_id) OR revision IS NOT ifnull(?3, revision))",
            )?
            .execute(params![id, m.global_id, m.revision])?;
        let dated = self
            .conn
            .prepare_cached("UPDATE message SET received_at = ?2, date = ?3 WHERE id = ?1 AND received_at <> ?2")?
            .execute([id, c.received_at, c.date])?;
        if dated > 0 {
            self.touch(row.thread);
        }
        self.set_remote_flags(row, m.flags)?;
        self.settle(row, spot)?;
        if let Some(key) = &m.thread_key {
            self.follow_server_thread(id, key)?;
        }
        Ok(())
    }

    /// Content never changes under the same revision, so only what was not known before is new.
    fn fill_in(
        &mut self,
        row: &Row,
        headers: MessageHeaders,
        parts: Vec<RemotePart>,
        c: &Columns,
    ) -> Res<()> {
        if c.traits & traits::VERIFIED != 0 && !row.has(traits::VERIFIED) {
            self.conn
                .prepare_cached("UPDATE message SET traits = traits | ?2 WHERE id = ?1")?
                .execute([row.id, traits::VERIFIED])?;
            self.touch(row.thread);
        }
        if let Some(snippet) = c.snippet.as_ref().filter(|s| !s.is_empty()) {
            let n = self
                .conn
                .prepare_cached("UPDATE message SET snippet = ?2 WHERE id = ?1 AND snippet = ''")?
                .execute(params![row.id, snippet])?;
            if n > 0 {
                self.touch(row.thread);
            }
        }
        if !parts.is_empty() && self.detail(row.id)?.is_none_or(|d| d.parts.is_empty()) {
            self.conn
                .prepare_cached("UPDATE message SET chips = ?2, attachments = ?3, traits = traits | ?4 WHERE id = ?1")?
                .execute(params![row.id, c.chips, c.attachments, c.traits])?;
            self.put_detail(row.id, &Detail { headers, parts })?;
            self.touch(row.thread);
        }
        Ok(())
    }
}
