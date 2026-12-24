//! Taking over what the server says.
//!
//! A batch of changes and the state that describes them are written in one transaction. Only truth
//! is written here; what the user sees follows from it, see `rows.rs`.
//!
//! # Knowing that a message is not there
//!
//! A row that waits for a new address must not wait forever. When a sync of the mailbox has
//! completed that began after the row started waiting, every arrival has been reported, and the
//! message was not among them. There is one exception: a sync without state reads the newest page
//! only, and leaves the rest to backfill. So a row that was waiting already when the state was
//! started from nothing (`sync_scope.base`) has time until backfill is done.
//!
//! "Before" and "after" are compared in ticks, see [`Work::tick`]: clocks can be set back.

use crate::Store;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use crate::message::{IncomingMessage, traits};
use crate::overlay::Intent;
use crate::people;
use crate::rows::{Identity, Likeness, Row, Sighting, Spot};
use crate::threads::Choice;
use crate::work::{Changes, Work};
use pr_types::{
    AccountId, Address, Error, MailboxId, MailboxRole, MessageId, RemoteFlags, RemoteMailbox,
    RemoteRef, Result, SyncReport, SyncScope, SyncState, Timestamp, UidRange, UidSet,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

/// Like [`pr_types::RemoteChange`], with parsed messages.
#[derive(Debug)]
pub enum Change {
    /// A mailbox or label we may not know yet.
    Mailbox(Box<RemoteMailbox>),
    /// A message we may or may not know. Everything but local intent is replaced.
    Upsert(Box<IncomingMessage>),
    /// Only flags or mailboxes changed. Ignored if the message is unknown.
    Update {
        /// Which message.
        r#ref: RemoteRef,
        /// New flags, if they changed.
        flags: Option<RemoteFlags>,
        /// New mailboxes, if they changed.
        mailboxes: Option<Vec<String>>,
    },
    /// The message has left the mailboxes of the scope.
    Remove(RemoteRef),
    /// Of the UIDs in `range`, exactly those in `present` still exist.
    RetainUids {
        /// `remote_id` of the mailbox.
        mailbox: String,
        /// The numbering the UIDs belong to.
        uidvalidity: u32,
        /// What was looked at.
        range: UidRange,
        /// What was found.
        present: UidSet,
    },
    /// Of the messages of the scope received in `from..until`, exactly those in `present` still
    /// exist.
    RetainIds {
        /// Beginning of what was looked at.
        from: Timestamp,
        /// Its end, exclusive.
        until: Timestamp,
        /// What was found.
        present: Vec<String>,
    },
    /// Addresses in this mailbox under any other UIDVALIDITY are void.
    ResetMailbox {
        /// `remote_id` of the mailbox.
        mailbox: String,
        /// The one that is valid.
        uidvalidity: u32,
    },
}

/// Changes and the state that is true once they are applied.
#[derive(Debug, Default)]
pub struct Batch {
    /// In the order the server reported them.
    pub changes: Vec<Change>,
    /// `None` leaves the stored state alone.
    pub state: Option<SyncState>,
    /// Return only when the batch is on disk whatever happens to the machine. For drop boxes, where
    /// messages are deleted from the server afterwards.
    pub durable: bool,
}

/// What a batch has changed.
#[derive(Debug, Default)]
pub struct Applied {
    /// New mail, for rules and notifications: see [`Store::arrivals`].
    pub new: Vec<MessageId>,
    /// Numbers of messages.
    pub report: SyncReport,
    /// For the UI. If there is new mail, tell it only after the rules have run.
    pub changes: Changes,
    /// A mailbox was mentioned that was not known before. The list of mailboxes should be fetched
    /// again, and the scopes with it.
    pub unknown_mailboxes: bool,
}

/// Messages that came from a server outside of a sync.
#[derive(Debug, Default)]
pub struct Found {
    /// In the order they were handed in.
    pub ids: Vec<MessageId>,
    /// For the UI.
    pub changes: Changes,
}

/// A server is asked for messages outside of a sync. See [`Store::begin_look`].
#[derive(Debug, Clone)]
pub struct Look {
    account: i64,
    /// Tick at which it began.
    began: i64,
    /// Those that were known then, by their address.
    known: HashMap<RemoteRef, i64>,
}

/// One call of [`pr_types::MailProvider::sync`] or `backfill`.
#[derive(Debug, Clone)]
pub struct Pass {
    account: i64,
    scope: String,
    backfill: bool,
    /// Tick and time at which this sync began. If it takes several calls, those of the first one.
    began: i64,
    began_at: Timestamp,
    /// When the completed sync before this one began.
    previous: Option<Timestamp>,
    /// The state committed last. `None` if the scope has to be read from the start.
    pub state: Option<SyncState>,
}

/// Progress of a scope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeStatus {
    /// Its id.
    pub scope: String,
    /// The state committed last.
    pub state: Option<SyncState>,
    /// Nothing older is left to fetch.
    pub complete: bool,
    /// When a sync has last succeeded.
    pub synced_at: Option<Timestamp>,
}

const DAY: Timestamp = 24 * 3600;
/// A message carries at most this many labels.
const MAX_PLACES: usize = 100;
/// Rows that lose their address in one transaction. Emptying a large folder elsewhere must not
/// keep a click waiting.
const MAX_REMOVALS: usize = crate::portion(1000);

impl Store {
    /// Remember which scopes an account has, and return how far each has come. A mailbox that was
    /// not part of its scope before is read by the next backfill, unless it was made here. The state
    /// of a scope that is not mentioned is deleted: when it comes back, it is read from the start.
    pub async fn set_scopes(
        &self,
        account: AccountId,
        scopes: Vec<SyncScope>,
    ) -> Result<Vec<ScopeStatus>> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let known: HashSet<&str> = scopes.iter().map(|s| s.id.as_str()).collect();
            for s in read_scopes(w.conn, account.0)? {
                if !known.contains(s.scope.as_str()) {
                    w.conn.execute(
                        "DELETE FROM sync_scope WHERE account_id = ?1 AND scope = ?2",
                        params![account.0, s.scope],
                    )?;
                }
            }
            for s in &scopes {
                w.register_scope(account.0, s)?;
            }
            w.conn.execute(
                "UPDATE account SET listed_at = ?2 WHERE id = ?1 AND listed_at IS NULL",
                [account.0, w.now],
            )?;
            read_scopes(w.conn, account.0)
        })
        .await
    }

    /// The server was asked at `asked_at` what has changed, and named none of these scopes. This is
    /// as good as a sync that finds nothing: a message that has disappeared elsewhere is not there,
    /// and is forgotten once this is known of all scopes. One that waits there has not arrived. A mailbox
    /// in which nothing ever happens is never synced, so nothing else would tell.
    pub async fn scopes_unchanged(
        &self,
        account: AccountId,
        scopes: Vec<String>,
        asked_at: Timestamp,
    ) -> Result<Changes> {
        // Asked every few minutes, while there is seldom anything to look for.
        let is_anything_missing = move |c: &Connection| -> Res<bool> {
            let sql = "SELECT 1 FROM message INDEXED BY message_gone WHERE account_id = ?1 AND gone_at < ?2
                       UNION ALL
                       SELECT 1 FROM message INDEXED BY message_waiting WHERE account_id = ?1 AND waiting IS NOT NULL
                       LIMIT 1";
            Ok(c.prepare_cached(sql)?.exists([account.0, asked_at])?)
        };
        if !self.read(Lane::Normal, is_anything_missing).await? {
            return Ok(Changes::default());
        }
        self.repeat(move |w| {
            let now = w.tick();
            for s in &scopes {
                // Of a sync that is not finished, only the part up to here has not changed.
                let found: Option<(i64, bool)> = w
                    .conn
                    .prepare_cached(
                        "SELECT base, complete FROM sync_scope
                         WHERE account_id = ?1 AND scope = ?2 AND state IS NOT NULL AND running IS NULL",
                    )?
                    .query_row(params![account.0, s], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                let Some((base, complete)) = found else { continue };
                let mailboxes = w.scope_mailboxes(account.0, s)?;
                if !w.expire(account.0, &mailboxes, if complete { 0 } else { base }, now)? {
                    return Ok(false);
                }
                w.conn
                    .prepare_cached(
                        "UPDATE sync_scope SET began_at = ?3 WHERE account_id = ?1 AND scope = ?2 AND began_at < ?3",
                    )?
                    .execute(params![account.0, s, asked_at])?;
            }
            Ok(true)
        })
        .await
    }

    /// Progress of all scopes of an account.
    pub async fn scopes(&self, account: AccountId) -> Result<Vec<ScopeStatus>> {
        self.read(Lane::Normal, move |c| read_scopes(c, account.0))
            .await
    }

    /// Before calling the provider's `sync`. The result goes to [`Store::apply_batch`] and
    /// [`Store::end_sync`].
    pub async fn begin_sync(&self, account: AccountId, scope: &SyncScope) -> Result<Pass> {
        let scope = scope.clone();
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.register_scope(account.0, &scope)?;
            let mut pass = w.pass(account.0, &scope.id, false)?;
            if pass.state.is_none() {
                w.start_over(account.0, &scope.id)?;
            }
            let running: Option<(i64, Timestamp)> = w
                .conn
                .prepare_cached(
                    "SELECT running, running_at FROM sync_scope WHERE account_id = ?1 AND scope = ?2
                       AND running IS NOT NULL AND running_at IS NOT NULL",
                )?
                .query_row(params![account.0, scope.id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some((tick, at)) = running {
                (pass.began, pass.began_at) = (tick, at);
            }
            Ok(pass)
        })
        .await
    }

    /// Before calling the provider's `backfill`. The result goes to [`Store::apply_batch`] and
    /// [`Store::end_backfill`].
    pub async fn begin_backfill(&self, account: AccountId, scope: &SyncScope) -> Result<Pass> {
        let scope = scope.clone();
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.register_scope(account.0, &scope)?;
            w.pass(account.0, &scope.id, true)
        })
        .await
    }

    /// Write changes and state in one transaction. Only the removal of very many messages is spread
    /// over several; the state is then part of the last one.
    pub async fn apply_batch(&self, pass: &Pass, batch: Batch) -> Result<Applied> {
        let mut out = Applied::default();
        let mut changes = batch.changes;
        oldest_first(&mut changes);
        let mut changes: VecDeque<Change> = changes.into();
        let commit = if batch.durable {
            Commit::Durable
        } else {
            Commit::Alone
        };
        loop {
            let (pass, state) = (pass.clone(), batch.state.clone());
            let (applied, rest) = self
                .write(Lane::Normal, commit, move |w| {
                    w.apply_batch(&pass, changes, state.as_ref())
                })
                .await?;
            out.new.extend(applied.new);
            out.report.added += applied.report.added;
            out.report.updated += applied.report.updated;
            out.report.removed += applied.report.removed;
            out.changes.merge(applied.changes);
            out.unknown_mailboxes |= applied.unknown_mailboxes;
            if rest.is_empty() {
                return Ok(out);
            }
            changes = rest;
        }
    }

    /// Before a server is asked for these messages with `fetch_messages`, because a search has found
    /// them, or because they are in a mailbox that is not kept here. The answer goes to
    /// [`Store::add_found`].
    pub async fn begin_look(&self, account: AccountId, refs: Vec<RemoteRef>) -> Result<Look> {
        self.write(Lane::Urgent, Commit::Grouped, move |w| {
            let mut known = HashMap::new();
            for r in refs {
                if let Some(row) = w.find(account.0, &r)?.filter(|row| !row.loose) {
                    known.insert(r, row.id);
                }
            }
            Ok(Look {
                account: account.0,
                began: w.tick(),
                known,
            })
        })
        .await
    }

    /// Take over messages found on the server, or in a mailbox that is not kept here. They change no
    /// scope, and are new mail only if the next sync says so. A message that is here already keeps
    /// its row.
    ///
    /// While the server was asked, operations and syncs went on. What they have told about a message
    /// since [`Store::begin_look`] is newer than its description here, and stays.
    pub async fn add_found(&self, look: &Look, messages: Vec<IncomingMessage>) -> Result<Found> {
        let look = look.clone();
        self.write(Lane::Urgent, Commit::Alone, move |w| {
            let mut src = w.source(look.account, None)?;
            let mut ids = Vec::with_capacity(messages.len());
            for m in messages {
                let row = w.find(look.account, &m.r#ref)?.filter(|row| !row.loose);
                let is_older = match (look.known.get(&m.r#ref), &row) {
                    // It has been moved, or is gone.
                    (Some(id), now) if now.as_ref().is_none_or(|row| row.id != *id) => {
                        if w.row(*id)?.is_some() {
                            ids.push(MessageId(*id));
                        }
                        true
                    }
                    (_, Some(row)) if row.seen > look.began => {
                        ids.push(MessageId(row.id));
                        true
                    }
                    _ => false,
                };
                if is_older {
                    continue;
                }
                let Some((id, is_new)) = w.upsert(&mut src, m)? else {
                    continue;
                };
                if is_new {
                    w.conn
                        .prepare_cached("UPDATE message SET traits = traits | ?2 WHERE id = ?1")?
                        .execute([id, traits::FOUND])?;
                }
                ids.push(MessageId(id));
            }
            Ok(Found {
                ids,
                changes: w.take_changes()?,
            })
        })
        .await
    }

    /// The server has named these messages as the newest in a mailbox that is not kept here; `whole`:
    /// there are no others. Returns the addresses of those we would have expected among them, the
    /// newest first. Whether they are gone or only somewhere else, the server has to be asked: see
    /// [`Store::not_there`].
    pub async fn unlisted(
        &self,
        mailbox: MailboxId,
        listed: Vec<RemoteRef>,
        whole: bool,
        limit: usize,
    ) -> Result<Vec<RemoteRef>> {
        self.read(Lane::Normal, move |c| {
            let named: HashSet<&RemoteRef> = listed.iter().collect();
            let uid = |r: &RemoteRef| match r {
                RemoteRef::Uid { uid, .. } => Some(*uid),
                RemoteRef::Id(_) => None,
            };
            let lowest = listed.iter().filter_map(uid).min();
            // By way of the conversations in the list: there is no index of all messages in a mailbox.
            let mut s = c.prepare_cached(
                "SELECT m.remote_id, b.remote_id, b.uidvalidity, m.uid, b.id = l.mailbox_id
                 FROM thread_mailbox l CROSS JOIN message m ON m.thread_id = l.thread_id
                   CROSS JOIN message_mailbox p ON p.message_id = m.id AND p.mailbox_id = l.mailbox_id
                   LEFT JOIN mailbox b ON b.id = m.box_id
                 WHERE l.mailbox_id = ?1 AND p.state & 1 AND m.loose = 0
                 ORDER BY m.received_at DESC, m.id DESC",
            )?;
            let mut rows = s.query([mailbox.0])?;
            // The second are as old as the last one that was named, or older. A folder counts them in the
            // order in which they came there, which can be another one.
            let (mut out, mut older) = (Vec::new(), Vec::new());
            while out.len() < limit
                && let Some(r) = rows.next()?
            {
                let address = match r.get::<_, Option<String>>(0)? {
                    Some(id) => Some(RemoteRef::Id(id)),
                    None => match (r.get(1)?, r.get(2)?, r.get(3)?) {
                        (Some(mailbox), Some(uidvalidity), Some(uid)) => {
                            Some(RemoteRef::Uid { mailbox, uidvalidity, uid })
                        }
                        _ => None,
                    },
                };
                let Some(address) = address else { continue };
                if named.contains(&address) {
                    out.append(&mut older);
                } else if older.len() < limit {
                    let is_later = r.get::<_, Option<bool>>(4)?.unwrap_or(false) && uid(&address) > lowest;
                    older.push((address, whole || lowest.is_some() && is_later));
                }
            }
            out.extend(older.into_iter().filter(|(_, expected)| *expected));
            Ok(out.into_iter().map(|(address, _)| address).take(limit).collect())
        })
        .await
    }

    /// The server was asked for these messages by their addresses, and does not have them there.
    pub async fn not_there(&self, account: AccountId, refs: Vec<RemoteRef>) -> Result<Changes> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let boxes = w.boxes()?;
            if boxes.account(account.0).is_none_or(|a| a.caps.drop_box) {
                return Ok(Changes::default());
            }
            for r in &refs {
                let Some(row) = w.find(account.0, r)?.filter(|row| !row.loose) else {
                    continue;
                };
                // If the server is just being asked to do something with it, that may be why it is not
                // there, and the answer tells more.
                if !w.ops(row.id)?.iter().any(|o| o.busy) {
                    w.lose_address(row.id)?;
                }
            }
            w.take_changes()
        })
        .await
    }

    /// The newest messages of a mailbox that [`NextOperation::sync_first`](crate::NextOperation) names
    /// and that no scope covers were handed over with [`Store::add_found`]. What still waits there is
    /// not there any more, just as if a sync had not found it. Like a sync, none of this may overlap
    /// with an operation of the account.
    pub async fn looked_into(&self, mailbox: MailboxId) -> Result<Changes> {
        self.repeat(move |w| {
            let account = w.boxes()?.get(mailbox.0).map(|b| b.account);
            match account {
                // If it is kept again meanwhile, the next sync tells.
                Some(a) if !w.is_covered(a, mailbox.0)? => {
                    let now = w.tick();
                    w.expire(a, &BTreeSet::from([mailbox.0]), 0, now)
                }
                _ => Ok(true),
            }
        })
        .await
    }

    /// The provider's `sync` has succeeded. `more`: it wants to be called again before everything
    /// that happened is known. Not to be called after an error.
    pub async fn end_sync(&self, pass: &Pass, more: bool) -> Result<Changes> {
        let pass = pass.clone();
        self.repeat(move |w| {
            if more {
                w.conn
                    .prepare_cached(
                        "UPDATE sync_scope SET running = ?3, running_at = ?4 WHERE account_id = ?1 AND scope = ?2",
                    )?
                    .execute(params![pass.account, pass.scope, pass.began, pass.began_at])?;
                return Ok(true);
            }
            w.end_sync(&pass)
        })
        .await
    }

    /// The provider's `backfill` has succeeded. `done`: nothing older is left.
    pub async fn end_backfill(&self, pass: &Pass, done: bool) -> Result<Changes> {
        if !done {
            return Ok(Changes::default());
        }
        let pass = pass.clone();
        self.repeat(move |w| w.end_backfill(&pass)).await
    }

    /// Do `step` until it has nothing left to do, in one transaction each time.
    async fn repeat(
        &self,
        step: impl Fn(&mut Work<'_>) -> Res<bool> + Send + Clone + 'static,
    ) -> Result<Changes> {
        let mut changes = Changes::default();
        loop {
            let step = step.clone();
            let (done, c) = self
                .write(Lane::Normal, Commit::Grouped, move |w| {
                    let done = step(w)?;
                    Ok((done, w.take_changes()?))
                })
                .await?;
            changes.merge(c);
            if done {
                return Ok(changes);
            }
        }
    }

    /// The state of a scope is of no use any more ([`pr_types::ErrorKind::StateExpired`]). The next
    /// sync starts from nothing; the messages stay, and what does not exist any more is found out.
    pub async fn reset_scope(&self, account: AccountId, scope: &str) -> Result<()> {
        let scope = scope.to_owned();
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.conn.execute(
                "UPDATE sync_scope SET state = NULL, complete = 0, running = NULL, running_at = NULL
                 WHERE account_id = ?1 AND scope = ?2",
                params![account.0, scope],
            )?;
            Ok(())
        })
        .await
    }

    /// UIDs the store holds for a mailbox under this UIDVALIDITY.
    pub async fn known_uids(
        &self,
        account: AccountId,
        mailbox: &str,
        uidvalidity: u32,
    ) -> Result<UidSet> {
        let mailbox = mailbox.to_owned();
        self.read(Lane::Normal, move |c| {
            let mut out = UidSet::new();
            let mut s = c.prepare_cached(
                "SELECT m.uid FROM mailbox b JOIN message m ON m.box_id = b.id
                 WHERE b.account_id = ?1 AND b.remote_id = ?2 AND b.uidvalidity = ?3 AND m.uid IS NOT NULL
                 ORDER BY m.uid",
            )?;
            let mut rows = s.query(params![account.0, mailbox, uidvalidity])?;
            while let Some(r) = rows.next()? {
                out.insert(r.get(0)?);
            }
            Ok(out)
        })
        .await
    }

    /// Ids under which messages of an account are known. For drop boxes.
    pub async fn known_ids(&self, account: AccountId) -> Result<Vec<String>> {
        self.read(Lane::Normal, move |c| {
            let ids = c
                .prepare_cached(
                    "SELECT remote_id FROM message WHERE account_id = ?1 AND remote_id IS NOT NULL AND loose = 0",
                )?
                .query_map([account.0], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(ids)
        })
        .await
    }
}

fn read_scopes(c: &Connection, account: i64) -> Res<Vec<ScopeStatus>> {
    let rows = c
        .prepare_cached("SELECT scope, state, complete, synced_at FROM sync_scope WHERE account_id = ?1 ORDER BY scope")?
        .query_map([account], |r| {
            Ok(ScopeStatus {
                scope: r.get(0)?,
                state: r.get::<_, Option<Vec<u8>>>(1)?.map(SyncState),
                complete: r.get(2)?,
                synced_at: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// What stays the same for all changes of a batch.
struct Source {
    account: i64,
    /// Its id. `None` for what was found by asking for it.
    scope: Option<String>,
    /// Local ids of the mailboxes the scope feeds.
    mailboxes: BTreeSet<i64>,
    /// The same and those that no scope feeds although one should. The engine may not know yet about
    /// a mailbox that a sync has mentioned, and what is removed from it is said only once.
    in_reach: BTreeSet<i64>,
    /// Messages can be in several mailboxes at once.
    multi: bool,
    drop_box: bool,
    unknown_mailboxes: bool,
}

/// Servers name the newest message first. Rows are numbered in the order in which they are made, and those
/// numbers tell which message comes first if several have arrived in the same second, like a series of patches or
/// the mail of an account that has moved.
fn oldest_first(changes: &mut [Change]) {
    let arrivals =
        |a: &Change, b: &Change| matches!((a, b), (Change::Upsert(_), Change::Upsert(_)));
    for run in changes.chunk_by_mut(arrivals) {
        run.sort_by_key(|c| match c {
            Change::Upsert(m) => {
                let uid = match m.r#ref {
                    RemoteRef::Uid { uid, .. } => uid,
                    RemoteRef::Id(_) => 0,
                };
                Some((m.received_at, m.headers.date.unwrap_or(m.received_at), uid))
            }
            _ => None,
        });
    }
}

impl Work<'_> {
    fn source(&mut self, account: i64, scope: Option<&str>) -> Res<Source> {
        let boxes = self.boxes()?;
        let Some(info) = boxes.account(account) else {
            return Err(Error::not_found("This account no longer exists").into());
        };
        let (multi, drop_box) = (info.caps.multi_mailbox, info.caps.drop_box);
        let mailboxes = scope
            .map(|s| self.scope_mailboxes(account, s))
            .transpose()?
            .unwrap_or_default();
        let mut in_reach = mailboxes.clone();
        if multi && scope.is_some() {
            const UNFED: &str = "SELECT id FROM mailbox WHERE account_id = ?1 AND home = 0 AND synced AND selectable
                AND id NOT IN (SELECT j.value FROM sync_scope s, json_each(s.mailboxes) j WHERE s.account_id = ?1)";
            let mut unfed = self.conn.prepare_cached(UNFED)?;
            in_reach.extend(
                unfed
                    .query_map([account], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<i64>>>()?,
            );
        }
        let scope = scope.map(str::to_owned);
        Ok(Source {
            account,
            scope,
            mailboxes,
            in_reach,
            multi,
            drop_box,
            unknown_mailboxes: false,
        })
    }

    /// A mailbox that a sync mentions belongs to its scope from now on. Otherwise a removal in it
    /// would be taken for one from another place, and nobody would say it twice.
    fn join_scope(&mut self, src: &mut Source, mailbox: i64) -> Res<()> {
        let boxes = self.boxes()?;
        let is_fed = boxes.get(mailbox).is_some_and(|b| b.synced && b.selectable)
            && (src.multi || boxes.is_folder(mailbox));
        let Some(scope) = src
            .scope
            .as_ref()
            .filter(|_| is_fed && !src.mailboxes.contains(&mailbox))
        else {
            return Ok(());
        };
        if self.is_covered(src.account, mailbox)? {
            return Ok(());
        }
        src.mailboxes.insert(mailbox);
        src.in_reach.insert(mailbox);
        self.conn
            .prepare_cached(
                "UPDATE sync_scope SET mailboxes = ?3 WHERE account_id = ?1 AND scope = ?2",
            )?
            .execute(params![
                src.account,
                scope,
                serde_json::to_string(&src.mailboxes)?
            ])?;
        self.conn
            .prepare_cached("UPDATE mailbox SET made = 0 WHERE id = ?1")?
            .execute([mailbox])?;
        Ok(())
    }

    /// Whether a sync tells what happens in this mailbox.
    fn is_covered(&self, account: i64, mailbox: i64) -> Res<bool> {
        let sql = "SELECT 1 FROM sync_scope s, json_each(s.mailboxes) j WHERE s.account_id = ?1 AND j.value = ?2";
        Ok(self.conn.prepare_cached(sql)?.exists([account, mailbox])?)
    }

    fn register_scope(&mut self, account: i64, scope: &SyncScope) -> Res<()> {
        let boxes = self.boxes()?;
        let Some(info) = boxes.account(account) else {
            return Err(Error::not_found("This account no longer exists").into());
        };
        let mut ids: BTreeSet<i64> = scope
            .mailboxes
            .iter()
            .filter_map(|m| info.remote(m))
            .collect();
        if ids.iter().any(|m| !boxes.is_folder(*m)) {
            // On Google all labels are in one folder, and whoever reads them reads that, even if the
            // user does not want on this device what has no label.
            ids.extend(boxes.with_shape(account, |s| s.rest));
        }
        let json = serde_json::to_string(&ids)?;
        let old: Option<String> = self
            .conn
            .prepare_cached(
                "SELECT mailboxes FROM sync_scope WHERE account_id = ?1 AND scope = ?2",
            )?
            .query_row(params![account, scope.id], |r| r.get(0))
            .optional()?;
        match old {
            Some(old) if old == json => return Ok(()),
            Some(old) => {
                let old: BTreeSet<i64> = serde_json::from_str(&old)?;
                self.conn.execute(
                    "UPDATE sync_scope SET mailboxes = ?3 WHERE account_id = ?1 AND scope = ?2",
                    params![account, scope.id, json],
                )?;
                let new = serde_json::to_string(&(&ids - &old))?;
                let unread = "SELECT 1 FROM mailbox WHERE id IN (SELECT value FROM json_each(?1)) AND made = 0";
                if self.conn.prepare_cached(unread)?.exists([new])? {
                    let tick = self.tick();
                    self.conn.execute(
                        "UPDATE sync_scope SET complete = 0, base = ?3 WHERE account_id = ?1 AND scope = ?2",
                        params![account, scope.id, tick],
                    )?;
                }
            }
            None => {
                self.conn.execute(
                    "INSERT INTO sync_scope(account_id, scope, mailboxes) VALUES(?1, ?2, ?3)",
                    params![account, scope.id, json],
                )?;
            }
        }
        // If it leaves the scope and comes back, something may have been missed.
        self.conn.execute("UPDATE mailbox SET made = 0 WHERE made = 1 AND id IN (SELECT value FROM json_each(?1))", [json])?;
        Ok(())
    }

    fn pass(&mut self, account: i64, scope: &str, backfill: bool) -> Res<Pass> {
        let (state, previous) = self
            .conn
            .prepare_cached(
                "SELECT state, began_at FROM sync_scope WHERE account_id = ?1 AND scope = ?2",
            )?
            .query_row(params![account, scope], |r| {
                Ok((r.get::<_, Option<Vec<u8>>>(0)?, r.get(1)?))
            })?;
        Ok(Pass {
            account,
            scope: scope.to_owned(),
            backfill,
            began: self.tick(),
            began_at: self.now,
            previous,
            state: state.map(SyncState),
        })
    }

    /// From now on only the newest part of the scope is covered, until backfill is done.
    fn start_over(&mut self, account: i64, scope: &str) -> Res<()> {
        let tick = self.tick();
        self.conn
            .prepare_cached("UPDATE sync_scope SET complete = 0, base = ?3 WHERE account_id = ?1 AND scope = ?2")?
            .execute(params![account, scope, tick])?;
        Ok(())
    }

    fn scope_mailboxes(&self, account: i64, scope: &str) -> Res<BTreeSet<i64>> {
        let json: Option<String> = self
            .conn
            .prepare_cached(
                "SELECT mailboxes FROM sync_scope WHERE account_id = ?1 AND scope = ?2",
            )?
            .query_row(params![account, scope], |r| r.get(0))
            .optional()?;
        Ok(json
            .map(|j| serde_json::from_str(&j))
            .transpose()?
            .unwrap_or_default())
    }

    /// Returns what has to wait for the next transaction.
    fn apply_batch(
        &mut self,
        pass: &Pass,
        mut changes: VecDeque<Change>,
        state: Option<&SyncState>,
    ) -> Res<(Applied, VecDeque<Change>)> {
        let mut out = Applied::default();
        if self.boxes()?.account(pass.account).is_none() {
            // The account was removed while its mail was still coming in.
            return Ok((out, VecDeque::new()));
        }
        let mut src = self.source(pass.account, Some(&pass.scope))?;
        let mut created = Vec::new();
        let mut budget = MAX_REMOVALS;
        while budget > 0
            && let Some(change) = changes.pop_front()
        {
            match change {
                Change::Mailbox(m) => {
                    let known = self
                        .boxes()?
                        .account(src.account)
                        .is_some_and(|a| a.remote(&m.remote_id).is_some());
                    if let Some((id, _)) = self.learn_mailbox(src.account, *m)? {
                        src.unknown_mailboxes |= !known;
                        self.join_scope(&mut src, id)?;
                    }
                }
                Change::Upsert(m) => match self.upsert(&mut src, *m)? {
                    Some((id, true)) => {
                        out.report.added += 1;
                        created.push(id);
                    }
                    Some((_, false)) => out.report.updated += 1,
                    None => {}
                },
                Change::Update {
                    r#ref,
                    flags,
                    mailboxes,
                } => {
                    if self.update(&mut src, &r#ref, flags, mailboxes)? {
                        out.report.updated += 1;
                    }
                }
                Change::Remove(r) => {
                    if self.remove(&src, &r)? {
                        out.report.removed += 1;
                    }
                }
                Change::RetainUids {
                    mailbox,
                    uidvalidity,
                    range,
                    present,
                } => {
                    let gone =
                        self.not_in(&mut src, &mailbox, uidvalidity, range, &present, budget)?;
                    for id in &gone {
                        self.lose_address(*id)?;
                    }
                    out.report.removed += gone.len() as u32;
                    budget -= gone.len();
                    if budget == 0 {
                        changes.push_front(Change::RetainUids {
                            mailbox,
                            uidvalidity,
                            range,
                            present,
                        });
                    }
                }
                Change::RetainIds {
                    from,
                    until,
                    present,
                } => {
                    let gone = self.not_among(&src, from, until, &present, budget)?;
                    for r in &gone {
                        self.remove(&src, r)?;
                    }
                    out.report.removed += gone.len() as u32;
                    budget -= gone.len();
                    if budget == 0 {
                        changes.push_front(Change::RetainIds {
                            from,
                            until,
                            present,
                        });
                    }
                }
                Change::ResetMailbox {
                    mailbox,
                    uidvalidity,
                } => {
                    if let Some(m) = self.mailbox_of(&mut src, &mailbox)? {
                        self.check_validity(m, uidvalidity)?;
                    }
                }
            }
        }

        if let Some(state) = state.filter(|_| changes.is_empty()) {
            // If the scope is gone by now, so is the need for its state.
            self.conn
                .prepare_cached(
                    "UPDATE sync_scope SET state = ?3 WHERE account_id = ?1 AND scope = ?2",
                )?
                .execute(params![pass.account, pass.scope, state.0])?;
        }
        for id in created {
            if self.arrived(pass, id)? {
                out.new.push(MessageId(id));
            }
        }
        out.changes = self.take_changes()?;
        out.unknown_mailboxes = src.unknown_mailboxes;
        Ok((out, changes))
    }

    /// Decide whether a row that has just been made is new mail, and mark it.
    fn arrived(&mut self, pass: &Pass, id: i64) -> Res<bool> {
        let boxes = self.boxes()?;
        let Some(row) = self.row(id)? else {
            return Ok(false);
        };
        let inbox = boxes
            .account(row.account)
            .and_then(|a| a.role(MailboxRole::Inbox));
        let Some(inbox) = inbox.filter(|m| row.truth().at.contains(m)) else {
            return Ok(false);
        };
        let choice = self.choice(row.thread)?.unwrap_or_default();
        let received: Timestamp = self
            .conn
            .prepare_cached("SELECT received_at FROM message WHERE id = ?1")?
            .query_row([id], |r| r.get(0))?;
        let previous = pass.previous.filter(|_| !pass.backfill);
        let recent = previous.is_some_and(|p| received >= p.saturating_sub(DAY));
        if !(recent || choice.muted) || self.was_here_before(&row, received, inbox)? {
            return Ok(false);
        }
        let touched = "SELECT 1 FROM action_message WHERE message_id = ?1 LIMIT 1";
        if self.conn.prepare_cached(touched)?.exists([id])? {
            // The user has found it before we did, and dealt with it.
            return Ok(false);
        }
        if choice.muted {
            // This includes older messages of the conversation that backfill has found.
            self.leave_inbox(&row)?;
        }
        if !recent {
            return Ok(false);
        }
        self.conn
            .prepare_cached("UPDATE message SET fresh = ?2, traits = traits | ?3 WHERE id = ?1")?
            .execute([id, self.now, traits::NEWS])?;
        if choice.snoozed_until.is_some() {
            self.choose(
                row.thread,
                &Choice {
                    snoozed_until: None,
                    returned_at: None,
                    ..choice
                },
            )?;
        }
        Ok(true)
    }

    /// Whether the message was on this device before the last sync of the inbox, or has left the inbox
    /// since it was reported. Then somebody has put it there, but it has not just been sent to us.
    fn was_here_before(&self, row: &Row, received: Timestamp, inbox: i64) -> Res<bool> {
        let passed: i64 = self
            .conn
            .prepare_cached("SELECT passed FROM mailbox WHERE id = ?1")?
            .query_row([inbox], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        let same = match row.mid {
            Some(_) => "mid = ?1",
            None => "mid IS NULL AND match_key = ?1",
        };
        Ok(self
            .conn
            .prepare_cached(&format!(
                "SELECT 1 FROM message m WHERE {same} AND id <> ?2
                   AND (global_id = ?4 OR match_key = ?5 AND size = ?6 AND received_at = ?7)
                   AND (born <= ?3 OR traits & ?8 AND NOT EXISTS (
                     SELECT 1 FROM message_mailbox WHERE message_id = m.id AND mailbox_id = ?9 AND state & 1)) LIMIT 1"
            ))?
            .exists(params![
                row.mid.unwrap_or(row.match_key),
                row.id,
                passed,
                row.global_id,
                row.match_key,
                row.size,
                received,
                traits::NEWS,
                inbox
            ])?)
    }

    /// The local id of a mailbox. One we do not know yet is created: the server mentioned it, so it
    /// exists, and its messages must not get lost. The next look at the list fills in the details.
    fn mailbox_of(&mut self, src: &mut Source, remote_id: &str) -> Res<Option<i64>> {
        let boxes = self.boxes()?;
        if let Some(id) = boxes.account(src.account).and_then(|a| a.remote(remote_id)) {
            return Ok(Some(id));
        }
        let id = self.add_placeholder(src.account, remote_id, src.multi)?;
        src.unknown_mailboxes |= id.is_some();
        if let Some(id) = id.filter(|_| src.multi) {
            self.join_scope(src, id)?;
        }
        Ok(id)
    }

    /// Make sure that uids are read under the numbering they belong to.
    pub fn check_validity(&mut self, mailbox: i64, uidvalidity: u32) -> Res<()> {
        let boxes = self.boxes()?;
        let Some(b) = boxes
            .get(mailbox)
            .filter(|b| b.uidvalidity != Some(uidvalidity))
        else {
            return Ok(());
        };
        self.conn
            .prepare_cached("UPDATE mailbox SET uidvalidity = ?2 WHERE id = ?1")?
            .execute(params![mailbox, uidvalidity])?;
        self.boxes_changed_silently();
        if b.uidvalidity.is_none() {
            return Ok(());
        }
        // None of the uids we have means anything any more. The messages stay where they are and
        // wait to be reported again.
        let tick = self.tick();
        self.conn
            .prepare_cached(
                "UPDATE message SET uid = NULL, loose = 1, waiting = ?2,
                   seen = max(seen, (SELECT seen FROM mailbox WHERE id = ?1))
                 WHERE box_id = ?1 AND uid IS NOT NULL",
            )?
            .execute([mailbox, tick])?;
        self.conn
            .prepare_cached(
                "UPDATE sync_scope SET complete = 0, base = ?3
                 WHERE account_id = ?1 AND EXISTS (SELECT 1 FROM json_each(mailboxes) WHERE value = ?2)",
            )?
            .execute([b.account, mailbox, tick])?;
        Ok(())
    }

    /// The message with this address, also if it has lost it since.
    fn find(&mut self, account: i64, r: &RemoteRef) -> Res<Option<Row>> {
        let id: Option<i64> = match r {
            RemoteRef::Id(id) => self.by_remote_id(account, id)?,
            RemoteRef::Uid {
                mailbox,
                uidvalidity,
                uid,
            } => {
                let boxes = self.boxes()?;
                let known = boxes
                    .account(account)
                    .and_then(|a| a.remote(mailbox))
                    .and_then(|id| boxes.get(id));
                match known.filter(|m| m.uidvalidity == Some(*uidvalidity)) {
                    Some(m) => self.by_uid(m.id, *uid)?,
                    None => None,
                }
            }
        };
        match id {
            Some(id) => self.row(id),
            None => Ok(None),
        }
    }

    /// Returns the id of the message and whether it is new here, at least to all syncs, or `None` if
    /// its mailbox is none for the user.
    fn upsert(&mut self, src: &mut Source, mut m: IncomingMessage) -> Res<Option<(i64, bool)>> {
        m.tidy();
        let mut spot = Spot {
            by_sync: src.scope.is_some(),
            ..Spot::default()
        };
        match &m.r#ref {
            RemoteRef::Id(id) => spot.remote_id = Some(id.clone()),
            RemoteRef::Uid {
                mailbox,
                uidvalidity,
                uid,
            } => {
                let Some(b) = self.mailbox_of(src, mailbox)? else {
                    return Ok(None);
                };
                self.check_validity(b, *uidvalidity)?;
                spot.uid = Some((b, *uid));
                spot.boxes.insert(b);
            }
        }
        self.add_places(src, &mut spot, &m.mailboxes)?;
        if spot.boxes.is_empty() {
            // It is somewhere, or the server would not mention it.
            spot.boxes.extend(src.mailboxes.first());
        }

        let mut row = self.find(src.account, &m.r#ref)?;
        if let (Some(r), Some(new)) = (&row, &m.global_id)
            && r.global_id.as_ref().is_some_and(|old| old != new)
        {
            // The address was given to another message, which must not happen, but does. The one we
            // know has lost its place.
            let id = r.id;
            self.lose_address(id)?;
            self.conn
                .prepare_cached("UPDATE message SET remote_id = NULL WHERE id = ?1")?
                .execute([id])?;
            row = None;
        }
        let continued = row.is_none();
        if let Some(mut row) =
            row.map_or_else(|| self.recognise(src, &m, &spot), |r| Ok(Some(r)))?
        {
            self.refresh(&row, m, &spot, continued)?;
            let id = self.unite_with_sent(row.id)?;
            self.count_if_sent(&row, id)?;
            row.id = id;
            let was_only_found = src.scope.is_some() && row.has(traits::FOUND);
            if was_only_found {
                self.conn
                    .prepare_cached("UPDATE message SET traits = traits & ~?2 WHERE id = ?1")?
                    .execute([row.id, traits::FOUND])?;
            }
            return Ok(Some((row.id, was_only_found)));
        }
        Ok(Some((self.insert(src.account, m, &spot, 0, None)?, true)))
    }

    fn add_places(&mut self, src: &mut Source, spot: &mut Spot, names: &[String]) -> Res<()> {
        for name in names.iter().take(MAX_PLACES) {
            let Some(b) = self.mailbox_of(src, name)? else {
                continue;
            };
            // On folder servers a message at a uid is in the folder of that uid and nowhere else.
            let other_folder = !src.multi && spot.uid.is_some() && self.boxes()?.is_folder(b);
            if !other_folder {
                spot.boxes.insert(b);
            }
        }
        Ok(())
    }

    /// Find out whether a message at a new address is one we know: first one that waits for its
    /// address here, then one that is lost.
    fn recognise(&mut self, src: &Source, m: &IncomingMessage, spot: &Spot) -> Res<Option<Row>> {
        let mut found: Vec<i64> = Vec::new();
        if let Some(global) = &m.global_id {
            // Where a message can be in several mailboxes there is one row for all of them, so this
            // is a move even if its old address is still valid.
            let any = src.multi;
            self.conn
                .prepare_cached(
                    "SELECT id FROM message WHERE account_id = ?1 AND global_id = ?2 AND (loose = 1 OR ?3) LIMIT 50",
                )?
                .query_map(params![src.account, global, any], |r| r.get(0))?
                .try_for_each(|id| id.map(|id| found.push(id)))?;
        }
        let keys = self.keys(src.account, &m.headers, m.received_at, m.size);
        self.conn
            .prepare_cached(
                "SELECT id FROM message WHERE match_key = ?1 AND loose = 1 ORDER BY id LIMIT 50",
            )?
            .query_map([keys.all], |r| r.get(0))?
            .try_for_each(|id| id.map(|id| found.push(id)))?;

        let new = Identity {
            global_id: m.global_id.as_deref(),
            key: keys.all,
            size: i64::try_from(m.size).unwrap_or(i64::MAX),
        };
        let boxes = self.boxes()?;
        let in_sent = spot
            .boxes
            .iter()
            .any(|b| boxes.role(*b) == Some(MailboxRole::Sent));
        let mut best = None;
        for id in found {
            let Some(row) = self.row(id)? else { continue };
            let Some(like) = row.identity().likeness(&new) else {
                continue;
            };
            let ops = self.ops(id)?;
            let uploading = ops
                .iter()
                .any(|o| matches!(o.intent, Intent::Append { to } if spot.boxes.contains(&to)));
            let expected = row.waiting.is_some_and(|(_, b)| spot.boxes.contains(&b))
                || row.has(traits::LOCAL) && uploading
                || row.has(traits::OUTBOX) && in_sent;
            // In a drop box the only difference can be that the server counts anew.
            let known =
                src.multi && like == Likeness::Certain || src.drop_box && like <= Likeness::Equal;
            // The user wanted that one deleted, not something that resembles it. What was uploaded from
            // here has a Message-ID that nothing else has, and only its size can be new to us.
            let deleting = ops
                .iter()
                .any(|o| matches!(o.intent, Intent::Delete { .. }));
            let ours = row.has(traits::UNDESCRIBED) && like == Likeness::Similar;
            if !(expected || known || row.gone_at.is_some())
                || deleting && like > Likeness::Equal && !ours
                // Ours can still be there, next to the one that was written elsewhere.
                || (deleting || row.waiting.is_some()) && self.is_rewritten(&row, &Sighting::of(m, spot))?
            {
                continue;
            }
            let rank = (like != Likeness::Certain, !expected, like, id);
            if best.as_ref().is_none_or(|(r, _)| rank < *r) {
                best = Some((rank, row));
            }
        }
        Ok(best.map(|(_, row)| row))
    }

    /// A server that sends a message may create it among the drafts, and move it to Sent when it is on its way. If a
    /// sync came in between, it has a row of its own by now, next to the one that the outbox knows. Only being in Sent
    /// proves that they are the same: until then the server may not have accepted it. Returns the row that is left.
    fn unite_with_sent(&mut self, id: i64) -> Res<i64> {
        let Some(row) = self.row(id)?.filter(|r| !r.has(traits::OUTBOX)) else {
            return Ok(id);
        };
        let boxes = self.boxes()?;
        if !row
            .truth()
            .at
            .iter()
            .any(|b| boxes.role(*b) == Some(MailboxRole::Sent))
        {
            return Ok(id);
        }
        let sql = "SELECT id FROM message WHERE match_key = ?1 AND loose = 1 AND traits & ?2 ORDER BY id LIMIT 1";
        let twin: Option<i64> = self
            .conn
            .prepare_cached(sql)?
            .query_row([row.match_key, traits::OUTBOX], |r| r.get(0))
            .optional()?;
        let Some(twin) = twin else { return Ok(id) };
        self.take_over(twin, id)?;
        Ok(twin)
    }

    /// Another device has sent what was a draft until now, so the user knows these people. Mail that is new in here
    /// has been counted already, and what is sent from here is when the server has taken it. `before`: as it was;
    /// `id`: what [`Self::unite_with_sent`] has said.
    fn count_if_sent(&mut self, before: &Row, id: i64) -> Res<()> {
        if before.id != id || before.has(traits::OURS) {
            return Ok(());
        }
        let Some(row) = self.row(id)? else {
            return Ok(());
        };
        let boxes = self.boxes()?;
        let is_sent = |r: &Row| {
            r.truth()
                .at
                .iter()
                .any(|b| boxes.role(*b) == Some(MailboxRole::Sent))
        };
        if is_sent(before) || !is_sent(&row) {
            return Ok(());
        }
        let (rcpt, date): (String, Timestamp) = self
            .conn
            .prepare_cached("SELECT rcpt, date FROM message WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let all: Vec<(Option<String>, String)> = serde_json::from_str(&rcpt)?;
        let all: Vec<_> = all
            .into_iter()
            .map(|(name, email)| Address { name, email })
            .collect();
        people::was_sent_to(self.conn, &all, date.min(self.now))
    }

    fn update(
        &mut self,
        src: &mut Source,
        r: &RemoteRef,
        flags: Option<RemoteFlags>,
        mailboxes: Option<Vec<String>>,
    ) -> Res<bool> {
        // What happens in a drop box is of no concern.
        let Some(row) = self.find(src.account, r)?.filter(|_| !src.drop_box) else {
            return Ok(false);
        };
        if let Some(f) = flags {
            self.set_remote_flags(&row, f)?;
        }
        if let Some(names) = mailboxes {
            let mut spot = Spot {
                remote_id: row.remote_id.clone(),
                uid: row.uid,
                by_sync: true,
                ..Spot::default()
            };
            spot.boxes.extend(row.uid.map(|(b, _)| b));
            self.add_places(src, &mut spot, &names)?;
            if !spot.boxes.is_empty() {
                self.settle(&row, &spot)?;
                let id = self.unite_with_sent(row.id)?;
                self.count_if_sent(&row, id)?;
            }
        }
        Ok(true)
    }

    /// The server says that a message has left the scope. Returns whether that is news.
    fn remove(&mut self, src: &Source, r: &RemoteRef) -> Res<bool> {
        let Some(row) = self
            .find(src.account, r)?
            .filter(|r| !r.loose && !src.drop_box)
        else {
            return Ok(false);
        };
        if matches!(r, RemoteRef::Id(_)) {
            let boxes = self.boxes()?;
            let at = row.truth().at;
            let holds = |m: &i64| src.multi || boxes.is_folder(*m);
            // Nobody says anything about mailboxes that are not kept here. If the message still is in
            // one, it is of no more interest than the rest of them.
            let keeps = |m: &i64| boxes.keeps(*m);
            if !at.iter().any(|m| holds(m) && src.in_reach.contains(m)) {
                // By now it is somewhere else.
                return Ok(false);
            }
            let rest: BTreeSet<i64> = at.difference(&src.in_reach).copied().collect();
            if rest.iter().any(keeps) {
                self.copy_filed(&row, &rest)?;
                self.set_places(&row, &rest)?;
                return Ok(true);
            }
        }
        self.lose_address(row.id)?;
        Ok(true)
    }

    /// Rows with a uid in `range` that is not in `present`, at most `limit`.
    fn not_in(
        &mut self,
        src: &mut Source,
        name: &str,
        uidvalidity: u32,
        range: UidRange,
        present: &UidSet,
        limit: usize,
    ) -> Res<Vec<i64>> {
        let Some(mailbox) = self.mailbox_of(src, name)? else {
            return Ok(Vec::new());
        };
        self.check_validity(mailbox, uidvalidity)?;
        let mut gone = Vec::new();
        let mut s = self.conn.prepare_cached(
            "SELECT uid, id FROM message WHERE box_id = ?1 AND uid BETWEEN ?2 AND ?3 ORDER BY uid",
        )?;
        let mut rows = s.query(params![mailbox, range.first, range.last])?;
        while gone.len() < limit
            && let Some(r) = rows.next()?
        {
            if !present.contains(r.get(0)?) {
                gone.push(r.get(1)?);
            }
        }
        Ok(gone)
    }

    /// Ids of messages of the scope that were received in `from..until` and are not in `present`.
    fn not_among(
        &mut self,
        src: &Source,
        from: Timestamp,
        until: Timestamp,
        present: &[String],
        limit: usize,
    ) -> Res<Vec<RemoteRef>> {
        let present: HashSet<&str> = present.iter().map(String::as_str).collect();
        let boxes = self.boxes()?;
        let mut gone = Vec::new();
        let mut s = self.conn.prepare_cached(
            "SELECT m.remote_id, p.mailbox_id FROM message m JOIN message_mailbox p ON p.message_id = m.id
             WHERE m.account_id = ?1 AND m.received_at >= ?2 AND m.received_at < ?3 AND m.remote_id IS NOT NULL
               AND m.loose = 0 AND p.state & 1
             ORDER BY m.received_at, m.id",
        )?;
        let mut rows = s.query([src.account, from, until])?;
        while gone.len() < limit
            && let Some(r) = rows.next()?
        {
            let id = r.get_ref(0)?.as_str().unwrap_or_default();
            let mailbox = r.get(1)?;
            let here = src.in_reach.contains(&mailbox) && (src.multi || boxes.is_folder(mailbox));
            if here
                && !present.contains(id)
                && gone
                    .last()
                    .is_none_or(|l| *l != RemoteRef::Id(id.to_owned()))
            {
                gone.push(RemoteRef::Id(id.to_owned()));
            }
        }
        Ok(gone)
    }

    /// Returns whether everything is done.
    fn end_sync(&mut self, pass: &Pass) -> Res<bool> {
        let scope: Option<(i64, bool)> = self
            .conn
            .prepare_cached(
                "SELECT base, complete FROM sync_scope WHERE account_id = ?1 AND scope = ?2",
            )?
            .query_row(params![pass.account, pass.scope], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((base, complete)) = scope else {
            return Ok(true);
        };
        let mailboxes = self.scope_mailboxes(pass.account, &pass.scope)?;
        if !self.expire(
            pass.account,
            &mailboxes,
            if complete { 0 } else { base },
            pass.began,
        )? {
            return Ok(false);
        }
        for m in &mailboxes {
            // Only a sync that covers the whole mailbox would have noticed every removal.
            self.conn
                .prepare_cached(
                    "UPDATE mailbox SET passed = max(passed, ?2), seen = iif(?3, max(seen, ?2), seen) WHERE id = ?1",
                )?
                .execute(params![m, pass.began, complete])?;
        }
        self.conn
            .prepare_cached(
                "UPDATE sync_scope SET running = NULL, running_at = NULL, began_at = ?3, synced_at = ?4,
                   missed = iif(complete, 0, missed)
                 WHERE account_id = ?1 AND scope = ?2",
            )?
            .execute(params![pass.account, pass.scope, pass.began_at, self.now])?;
        Ok(true)
    }

    fn end_backfill(&mut self, pass: &Pass) -> Res<bool> {
        let base: Option<i64> = self
            .conn
            .prepare_cached("SELECT base FROM sync_scope WHERE account_id = ?1 AND scope = ?2")?
            .query_row(params![pass.account, pass.scope], |r| r.get(0))
            .optional()?;
        // If the scope was started anew since, or has got another mailbox, there is more to read than
        // this pass knew of.
        let Some(base) = base.filter(|b| *b < pass.began) else {
            return Ok(true);
        };
        let mailboxes = self.scope_mailboxes(pass.account, &pass.scope)?;
        if !self.expire(pass.account, &mailboxes, 0, base.saturating_add(1))? {
            return Ok(false);
        }
        self.conn
            .prepare_cached(
                "UPDATE sync_scope SET complete = 1 WHERE account_id = ?1 AND scope = ?2",
            )?
            .execute(params![pass.account, pass.scope])?;
        Ok(true)
    }

    /// Give up on rows that have been waiting in these mailboxes since a tick between `after` and
    /// `before`, exclusive. Returns whether that was all of them.
    fn expire(
        &mut self,
        account: i64,
        mailboxes: &BTreeSet<i64>,
        after: i64,
        before: i64,
    ) -> Res<bool> {
        let ids = self
            .conn
            .prepare_cached(
                "SELECT id FROM message WHERE account_id = ?1 AND waiting > ?2 AND waiting < ?3
                   AND box_id IN (SELECT value FROM json_each(?4)) LIMIT ?5",
            )?
            .query_map(
                params![
                    account,
                    after,
                    before,
                    serde_json::to_string(mailboxes)?,
                    MAX_REMOVALS as i64
                ],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        for id in &ids {
            self.lose_address(*id)?;
        }
        Ok(ids.len() < MAX_REMOVALS)
    }

    /// The messages of a mailbox are not kept here any more, or `again` after a while. What has
    /// happened to them in between is not known, so whatever feeds it is read from the start.
    pub fn forget_mailbox_state(
        &mut self,
        account: i64,
        mailbox: MailboxId,
        again: bool,
    ) -> Res<()> {
        self.conn.execute(
            "DELETE FROM sync_scope WHERE account_id = ?1 AND mailboxes = json_array(?2)",
            [account, mailbox.0],
        )?;
        if again {
            // Only if nobody has set the scopes since. Otherwise it is new to them.
            let tick = self.tick();
            self.conn.execute(
                "UPDATE sync_scope SET state = NULL, running = NULL, running_at = NULL, complete = 0, base = ?3
                 WHERE account_id = ?1 AND EXISTS (SELECT 1 FROM json_each(mailboxes) WHERE value = ?2)",
                [account, mailbox.0, tick],
            )?;
        }
        Ok(())
    }
}
