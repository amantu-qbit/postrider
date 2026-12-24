//! Mailboxes: keeping our list equal to the server's without losing what belongs to them.
//!
//! Besides the server's mailboxes there are some that exist only here: ones an action needed and
//! that are about to be created ([`Home::Planned`]), and the folders of drop boxes ([`Home::Here`]).

use crate::Store;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use crate::names;
use crate::overlay::Intent;
use crate::queue::{Answer, Refused, Report};
use crate::roles::{Virtual, role_from, role_number};
use crate::text::{clip, one_line};
use crate::work::{Boxes, Changes, Home, Work, clamp};
use pr_types::api::Mailbox;
use pr_types::{
    AccountId, Error, Flags, MailboxId, MailboxKind, MailboxRole, OpOutcome, RemoteMailbox, Result,
    Timestamp,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeSet, HashMap, HashSet};

/// What comparing the lists of mailboxes brought.
#[derive(Debug, Default)]
pub struct Reconciled {
    /// Mailboxes that are new here.
    pub added: Vec<MailboxId>,
    /// Mailboxes that the server did not mention. They stay until a sync of their scope says
    /// `NotFound`, too; then call [`Store::remove_mailbox`].
    pub missing: Vec<MailboxId>,
    /// Changes that were given up because the mailbox they were for is gone, as in [`Answer`].
    pub refused: Vec<Refused>,
    /// For the UI.
    pub changes: Changes,
}

/// Settings of a mailbox that exist only on this device. `None` leaves a value as it is.
#[derive(Debug, Clone, Default)]
pub struct MailboxSettings {
    /// Hex colour. Empty returns to the server's.
    pub color: Option<String>,
    /// Do not show it in the sidebar.
    pub hidden: Option<bool>,
    /// Keep its messages on this device.
    pub synced: Option<bool>,
    /// Use it for this, instead of the mailbox used so far.
    pub role: Option<MailboxRole>,
}

/// A mailbox on the server, with what is needed to talk to the server about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMailbox {
    /// Local id.
    pub id: MailboxId,
    /// Its account.
    pub account_id: AccountId,
    /// Its messages are wanted on this device.
    pub synced: bool,
    /// As the server described it. The role is the one in effect, which may be the user's choice.
    pub remote: RemoteMailbox,
}

/// How far to go when a mailbox is emptied: exactly what the user had seen, not what has arrived
/// since. For [`pr_types::RemoteOp::EmptyMailbox`] and [`Store::mailbox_emptied`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmptyLimits {
    /// The newest message in it was received then.
    pub received_until: Timestamp,
    /// UIDVALIDITY and the highest UID, on IMAP.
    pub last_uid: Option<(u32, u32)>,
}

/// What a list from the server has brought.
#[derive(Default)]
struct Listed {
    added: Vec<MailboxId>,
    missing: Vec<MailboxId>,
    /// Of a former server and unknown to the new one, or not able to hold anything any more.
    retired: Vec<MailboxId>,
}

/// Messages per transaction when a mailbox disappears.
const CHUNK: i64 = crate::portion(500) as i64;
/// Conversations that are brought up to date in the same transaction as the change that made it
/// necessary. If there are more, it is done in steps.
const AT_ONCE: usize = crate::portion(300);
const MAX_MAILBOXES: usize = 10_000;
const MAX_DEPTH: usize = 50;
const MAX_NAME: usize = 1000;
/// Position of what the server does not list.
const LAST: i64 = u32::MAX as i64;

impl Store {
    /// All mailboxes of all accounts, in the order the servers list them.
    pub async fn mailboxes(&self) -> Result<Vec<Mailbox>> {
        self.read(Lane::Urgent, |c| read_mailboxes(c, None)).await
    }

    /// One mailbox.
    pub async fn mailbox(&self, id: MailboxId) -> Result<Mailbox> {
        self.read(Lane::Urgent, move |c| one_mailbox(c, id.0)).await
    }

    /// The mailboxes of an account as the server described them last. Allows starting without
    /// asking for the list first.
    pub async fn stored_mailboxes(&self, account: AccountId) -> Result<Vec<StoredMailbox>> {
        self.read(Lane::Normal, move |c| {
            let known = Known::load(c, account.0)?;
            let names: HashMap<i64, String> =
                known.iter().map(|k| (k.id, k.remote_id.clone())).collect();
            Ok(known
                .into_iter()
                .filter(|k| k.home == Home::Server)
                .map(|k| StoredMailbox {
                    id: MailboxId(k.id),
                    account_id: account,
                    synced: k.synced,
                    remote: RemoteMailbox {
                        remote_id: k.remote_id,
                        path: k.path,
                        parent: k.parent_id.and_then(|p| names.get(&p).cloned()),
                        stable_id: k.stable_id,
                        role: k.role,
                        kind: k.kind,
                        selectable: k.selectable,
                        subscribed: k.subscribed,
                        can_rename: k.can_rename,
                        can_delete: k.can_delete,
                        total: None,
                        unread: None,
                        color: k.remote_color,
                    },
                })
                .collect())
        })
        .await
    }

    /// Change how a mailbox is shown and used. If `synced` changes, ask the provider for the scopes
    /// again and pass them to [`Store::set_scopes`]. Mail that is not to be kept any more is out of
    /// all lists but that of the mailbox itself at once, and deleted by [`Store::tidy`]. A drop box
    /// has to be kept.
    pub async fn set_mailbox_settings(
        &self,
        id: MailboxId,
        s: MailboxSettings,
    ) -> Result<(Mailbox, Changes)> {
        let changes = self
            .write(Lane::Urgent, Commit::Grouped, move |w| {
                w.set_mailbox_settings(id.0, &s)?;
                w.take_changes()
            })
            .await?;
        let changes = self.settle(changes).await?;
        Ok((self.mailbox(id).await?, changes))
    }

    /// Make our list of mailboxes equal to the server's. Afterwards pass the scopes to
    /// [`Store::set_scopes`].
    ///
    /// A mailbox that was renamed elsewhere keeps its local id, settings and messages if the server
    /// tells which one it was. An empty list, or one without the inbox we already know, is refused:
    /// rather than having lost everything, the server has a problem.
    pub async fn reconcile_mailboxes(
        &self,
        account: AccountId,
        list: Vec<RemoteMailbox>,
    ) -> Result<Reconciled> {
        let ((listed, refused), changes) = self
            .write(Lane::Normal, Commit::Alone, move |w| {
                let mut report = Report::default();
                let listed = w.reconcile(account.0, list, &mut report)?;
                let Answer {
                    changes, refused, ..
                } = w.answer(report)?;
                Ok(((listed, refused), changes))
            })
            .await?;
        let mut changes = self.settle(changes).await?;
        for id in listed.retired {
            changes.merge(self.finish_mailbox_removal(id).await?);
        }
        Ok(Reconciled {
            added: listed.added,
            missing: listed.missing,
            refused,
            changes,
        })
    }

    /// The account belongs to another server or user name from now on. No address is valid any more
    /// and every scope starts from the beginning. The rows wait to be recognised; the ones that do
    /// not turn up again are deleted, except what exists only here.
    ///
    /// Mailboxes keep their ids and settings if the first list of the new server has them under the
    /// same name or role. Until then nothing is sent there.
    pub async fn reset_account(&self, account: AccountId) -> Result<Changes> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.reset_account(account.0)?;
            w.take_changes()
        })
        .await
    }

    /// Take over a mailbox that was just created on the server on the user's request.
    pub async fn add_mailbox(
        &self,
        account: AccountId,
        m: RemoteMailbox,
        color: Option<String>,
    ) -> Result<Mailbox> {
        self.write(Lane::Urgent, Commit::Grouped, move |w| {
            let Some((id, is_new)) = w.learn_mailbox(account.0, m)? else {
                return Err(Error::invalid("This name cannot be used for a label").into());
            };
            if let Some(color) = color {
                w.conn.execute(
                    "UPDATE mailbox SET color = ?2 WHERE id = ?1",
                    params![id, clip(&color, 50)],
                )?;
            }
            // Something the user has just created should be visible.
            w.conn
                .execute("UPDATE mailbox SET hidden = 0 WHERE id = ?1", [id])?;
            let wanted = w
                .boxes()?
                .get(id)
                .filter(|b| b.selectable != b.synced)
                .map(|b| b.selectable);
            if let Some(synced) = wanted {
                w.set_synced(id, synced)?;
            }
            w.conn.execute(
                "UPDATE mailbox SET made = ?2 WHERE id = ?1",
                params![id, is_new],
            )?;
            w.boxes_changed();
            one_mailbox(w.conn, id)
        })
        .await
    }

    /// Take over the result of [`pr_types::RemoteOp::RenameMailbox`].
    pub async fn rename_mailbox(&self, id: MailboxId, outcome: OpOutcome) -> Result<Changes> {
        let mut changes = Changes::default();
        // A label that is a keyword gets its name from one message to the next, and a sync that sees
        // some of them in the meantime knows only that there is another label.
        if let Some(name) = outcome.mailbox.as_ref().map(|m| m.remote_id.clone()) {
            let twin = self
                .read(Lane::Urgent, move |c| twin_of(c, id.0, &name))
                .await?;
            if let Some(twin) = twin {
                changes = self
                    .for_each_message_in(MailboxId(twin), move |w, m| w.relabel(m, twin, id.0))
                    .await?;
            }
        }
        let last = self
            .write(Lane::Urgent, Commit::Grouped, move |w| {
                w.rename_mailbox(id.0, outcome)?;
                w.take_changes()
            })
            .await?;
        changes.merge(last);
        Ok(changes)
    }

    /// Empty a mailbox that the user wants to delete: what is in no other goes to the trash, through
    /// the queue. Servers refuse to delete a mailbox that holds messages, so this has to be called
    /// until it returns that nothing is left there, with a sync of the mailbox before the last time.
    /// A mere label needs none of that: deleting it takes it off all messages.
    pub async fn vacate_mailbox(&self, id: MailboxId) -> Result<(u32, Changes)> {
        let is_place = self
            .read(Lane::Normal, move |c| {
                let boxes = Boxes::load(c)?;
                let b = boxes.get(id.0).filter(|b| !b.gone).ok_or_else(no_mailbox)?;
                if matches!(b.role, Some(MailboxRole::Inbox | MailboxRole::Trash)) {
                    return Err(Error::invalid("This mailbox cannot be deleted").into());
                }
                let has_folders = boxes.all().any(|o| o.account == b.account && o.is_folder());
                Ok(b.is_folder() || boxes.is_multi(b.account) && !has_folders)
            })
            .await?;
        if !is_place {
            return Ok((0, Changes::default()));
        }
        let changes = self
            .for_each_message_in(id, move |w, m| w.vacate(m, id.0))
            .await?;
        let left = self
            .read(Lane::Normal, move |c| {
                let sql =
                    "SELECT count(*) FROM message_mailbox WHERE mailbox_id = ?1 AND state & 1";
                Ok(c.query_row(sql, [id.0], |r| r.get(0))?)
            })
            .await?;
        Ok((clamp(left), changes))
    }

    /// Remove a mailbox that does not exist on the server any more. Messages that were only there
    /// disappear, but are recognised if they turn up elsewhere soon. What was to be put there stays
    /// where it is. If this is interrupted, [`Store::catch_up`] continues.
    pub async fn remove_mailbox(&self, id: MailboxId) -> Result<Answer> {
        let mut answer = self
            .write(Lane::Normal, Commit::Alone, move |w| {
                let mut report = Report::default();
                w.retire_mailbox(id.0, &mut report)?;
                w.answer(report)
            })
            .await?;
        answer.changes.merge(self.finish_mailbox_removal(id).await?);
        Ok(answer)
    }

    pub(crate) async fn finish_mailbox_removal(&self, id: MailboxId) -> Result<Changes> {
        // In portions, so that nothing else has to wait for a large mailbox.
        let mut changes = self
            .for_each_message_in(id, move |w, m| {
                let Some(row) = w.row(m)? else { return Ok(()) };
                w.leave_mailbox(&row, id.0)
            })
            .await?;
        let done = self
            .write(Lane::Normal, Commit::Grouped, move |w| {
                let gone = w
                    .conn
                    .execute("DELETE FROM mailbox WHERE id = ?1 AND gone = 1", [id.0])?;
                if gone > 0 {
                    w.conn.execute(
                        "UPDATE mailbox SET parent_id = NULL WHERE parent_id = ?1",
                        [id.0],
                    )?;
                    w.conn.execute(
                        "DELETE FROM list_count WHERE mailbox_id = ?1 AND total = 0",
                        [id.0],
                    )?;
                    w.boxes_changed();
                }
                w.take_changes()
            })
            .await?;
        changes.merge(done);
        Ok(changes)
    }

    /// What to delete when the user empties this mailbox now.
    pub async fn empty_limits(&self, id: MailboxId) -> Result<EmptyLimits> {
        self.read(Lane::Urgent, move |c| {
            let received_until: Option<Timestamp> = c.query_row(
                "SELECT max(m.received_at) FROM message_mailbox p JOIN message m ON m.id = p.message_id
                 WHERE p.mailbox_id = ?1",
                [id.0],
                |r| r.get(0),
            )?;
            let last_uid = c
                .query_row(
                    "SELECT b.uidvalidity, (SELECT max(uid) FROM message WHERE box_id = b.id AND uid IS NOT NULL)
                     FROM mailbox b WHERE b.id = ?1",
                    [id.0],
                    |r| Ok(r.get::<_, Option<u32>>(0)?.zip(r.get::<_, Option<u32>>(1)?)),
                )
                .optional()?
                .ok_or_else(no_mailbox)?;
            Ok(EmptyLimits { received_until: received_until.unwrap_or(0), last_uid })
        })
        .await
    }

    /// The server has permanently deleted what was in a mailbox.
    pub async fn mailbox_emptied(&self, id: MailboxId, limits: EmptyLimits) -> Result<Changes> {
        self.for_each_message_in(id, move |w, m| {
            let Some(row) = w
                .row(m)?
                .filter(|r| r.exists() && r.truth().at.contains(&id.0))
            else {
                return Ok(());
            };
            let covered = match (row.uid, limits.last_uid) {
                (Some((mailbox, uid)), Some((validity, last))) => {
                    let known = w.boxes()?.get(mailbox).and_then(|b| b.uidvalidity);
                    known == Some(validity) && uid <= last
                }
                // Under way to this mailbox: the next sync tells whether it was deleted.
                (None, _) if row.waiting.is_some() => false,
                _ => w.received_at(m)? <= limits.received_until,
            };
            if !covered {
                return Ok(());
            }
            let mut elsewhere = row.truth().at;
            elsewhere.remove(&id.0);
            if w.boxes()?.is_multi(row.account) && !elsewhere.is_empty() {
                w.set_places(&row, &elsewhere)
            } else {
                w.purge(m)
            }
        })
        .await
    }

    /// Do something with every message that is in a mailbox in anybody's opinion.
    async fn for_each_message_in(
        &self,
        id: MailboxId,
        f: impl Fn(&mut Work<'_>, i64) -> Res<()> + Send + Clone + 'static,
    ) -> Result<Changes> {
        let mut changes = Changes::default();
        let mut after = 0;
        loop {
            let f = f.clone();
            let (last, c) = self
                .write(Lane::Normal, Commit::Alone, move |w| {
                    let ids = w
                        .conn
                        .prepare_cached(
                            "SELECT message_id FROM message_mailbox WHERE message_id > ?2 AND mailbox_id = ?1
                             ORDER BY message_id LIMIT ?3",
                        )?
                        .query_map([id.0, after, CHUNK], |r| r.get(0))?
                        .collect::<rusqlite::Result<Vec<i64>>>()?;
                    for m in &ids {
                        f(w, *m)?;
                    }
                    Ok((ids.last().copied(), w.take_changes()?))
                })
                .await?;
            changes.merge(c);
            match last {
                Some(l) => after = l,
                None => return Ok(changes),
            }
        }
    }
}

/// The label that a sync has made of this one while it was getting its new name.
fn twin_of(c: &Connection, id: i64, new: &str) -> Res<Option<i64>> {
    if !new.starts_with("kw:") {
        return Ok(None);
    }
    Ok(c.prepare_cached(
        "SELECT t.id FROM mailbox m JOIN mailbox t USING (account_id)
         WHERE m.id = ?1 AND t.id <> m.id AND t.remote_id = ?2 AND t.gone = 0",
    )?
    .query_row(params![id, new], |r| r.get(0))
    .optional()?)
}

/// Mailboxes in order, one of them replaced by another.
fn swapped(all: &[i64], from: i64, to: i64) -> Vec<i64> {
    let mut all: Vec<i64> = all
        .iter()
        .map(|m| if *m == from { to } else { *m })
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

fn no_mailbox() -> Error {
    Error::not_found("This mailbox no longer exists")
}

/// A row of `mailbox`.
#[derive(Debug)]
struct Known {
    id: i64,
    remote_id: String,
    home: Home,
    stable_id: Option<String>,
    parent_id: Option<i64>,
    path: Vec<String>,
    /// In effect.
    role: Option<MailboxRole>,
    remote_role: Option<MailboxRole>,
    chosen_role: Option<MailboxRole>,
    kind: MailboxKind,
    remote_color: Option<String>,
    synced: bool,
    selectable: bool,
    subscribed: bool,
    can_rename: bool,
    can_delete: bool,
}

impl Known {
    fn load(c: &Connection, account: i64) -> Res<Vec<Self>> {
        let role = |n: Option<i64>| n.and_then(role_from);
        let mut out = Vec::new();
        let mut s = c.prepare_cached(
            "SELECT id, remote_id, home, stable_id, parent_id, path, role, remote_role, chosen_role, kind, remote_color,
                    synced, selectable, subscribed, can_rename, can_delete
             FROM mailbox WHERE account_id = ?1 AND gone = 0 ORDER BY position, id",
        )?;
        let mut rows = s.query([account])?;
        while let Some(r) = rows.next()? {
            out.push(Self {
                id: r.get(0)?,
                remote_id: r.get(1)?,
                home: Home::from(r.get(2)?),
                stable_id: r.get(3)?,
                parent_id: r.get(4)?,
                path: serde_json::from_str(&r.get::<_, String>(5)?)?,
                role: role(r.get(6)?),
                remote_role: role(r.get(7)?),
                chosen_role: role(r.get(8)?),
                kind: kind_from(r.get(9)?),
                remote_color: r.get(10)?,
                synced: r.get(11)?,
                selectable: r.get(12)?,
                subscribed: r.get(13)?,
                can_rename: r.get(14)?,
                can_delete: r.get(15)?,
            });
        }
        Ok(out)
    }

    /// A mailbox that an action wanted, and that somebody else has created before us, or one of the
    /// server before this one.
    fn is_plan_for(&self, m: &RemoteMailbox) -> bool {
        let same_name = self.path.len() == m.path.len()
            && self
                .path
                .iter()
                .zip(&m.path)
                .all(|(a, b)| a.to_lowercase() == b.to_lowercase());
        matches!(self.home, Home::Planned | Home::Former)
            && self.kind == m.kind
            && (self.role.is_some() && self.role == m.role || same_name)
    }
}

fn kind_from(n: i64) -> MailboxKind {
    if n == 0 {
        MailboxKind::Folder
    } else {
        MailboxKind::Label
    }
}

fn kind_number(k: MailboxKind) -> i64 {
    match k {
        MailboxKind::Folder => 0,
        MailboxKind::Label => 1,
    }
}

fn one_mailbox(c: &Connection, id: i64) -> Res<Mailbox> {
    Ok(read_mailboxes(c, Some(id))?.pop().ok_or_else(no_mailbox)?)
}

fn read_mailboxes(c: &Connection, only: Option<i64>) -> Res<Vec<Mailbox>> {
    let mut out = Vec::new();
    let mut s = c.prepare_cached(
        "SELECT m.id, m.account_id, m.parent_id, m.path, m.role, m.kind, ifnull(m.color, m.remote_color), m.position,
                m.hidden, m.synced, m.selectable, m.can_rename, m.can_delete,
                iif(m.synced, ifnull(n.total, 0), 0), iif(m.synced, ifnull(n.unread, 0), 0)
         FROM mailbox m JOIN account a ON a.id = m.account_id LEFT JOIN list_count n ON n.mailbox_id = m.id
         WHERE m.gone = 0 AND a.removed = 0 AND m.id = ifnull(?1, m.id)
         ORDER BY a.position, a.id, m.position, m.id",
    )?;
    let mut rows = s.query([only])?;
    while let Some(r) = rows.next()? {
        let mut path: Vec<String> = serde_json::from_str(&r.get::<_, String>(3)?)?;
        out.push(Mailbox {
            id: MailboxId(r.get(0)?),
            account_id: AccountId(r.get(1)?),
            parent_id: r.get::<_, Option<i64>>(2)?.map(MailboxId),
            name: path.pop().unwrap_or_default(),
            role: r.get::<_, Option<i64>>(4)?.and_then(role_from),
            kind: kind_from(r.get(5)?),
            color: r.get(6)?,
            position: clamp(r.get(7)?),
            hidden: r.get(8)?,
            synced: r.get(9)?,
            selectable: r.get(10)?,
            can_rename: r.get(11)?,
            can_delete: r.get(12)?,
            total: clamp(r.get(13)?),
            unread: clamp(r.get(14)?),
        });
    }
    Ok(out)
}

fn tidy(mut m: RemoteMailbox) -> RemoteMailbox {
    m.path.truncate(MAX_DEPTH);
    for name in &mut m.path {
        *name = one_line(name, 500);
    }
    if m.path.is_empty() {
        m.path.push(one_line(&m.remote_id, 500));
    }
    m.color = m.color.map(|c| clip(&c, 50).to_owned());
    m.stable_id.take_if(|s| s.is_empty() || s.len() > MAX_NAME);
    m
}

/// Names that cannot be real, or that programs use for their own purposes: keywords starting with
/// `$` are not labels, except the five tags of Thunderbird.
fn is_usable(remote_id: &str) -> bool {
    let named = !remote_id.is_empty() && remote_id.len() <= MAX_NAME;
    let internal = remote_id.strip_prefix("kw:").is_some_and(|k| {
        let tag = k
            .to_ascii_lowercase()
            .strip_prefix("$label")
            .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5"));
        !tag && (k.starts_with('$') || k.starts_with('\\') || Flags::from_keyword(k).is_some())
    });
    named && !internal
}

/// A `remote_id` for something the server does not know. No server uses control characters.
fn made_up(what: &str) -> String {
    format!("\u{1}{what}")
}

impl Work<'_> {
    fn reconcile(
        &mut self,
        account: i64,
        list: Vec<RemoteMailbox>,
        report: &mut Report,
    ) -> Res<Listed> {
        self.require_account(account)?;
        let mut seen = HashSet::new();
        let list: Vec<RemoteMailbox> = list
            .into_iter()
            .filter(|m| is_usable(&m.remote_id) && seen.insert(m.remote_id.clone()))
            .take(MAX_MAILBOXES)
            .map(tidy)
            .collect();
        let known = Known::load(self.conn, account)?;
        let inbox = Some(MailboxRole::Inbox);
        if list.is_empty()
            || known.iter().any(|k| k.remote_role == inbox) && !list.iter().any(|m| m.role == inbox)
        {
            return Err(Error::protocol("The server sent an incomplete list of mailboxes").into());
        }

        // A folder that is deleted while there are others in it stays as a mere name. What was in it
        // is gone all the same, and does not come back with a folder of this name.
        let names: HashSet<&str> = list
            .iter()
            .filter(|m| !m.selectable)
            .map(|m| m.remote_id.as_str())
            .collect();
        let is_hollow = |k: &Known| {
            k.home == Home::Server && k.selectable && names.contains(k.remote_id.as_str())
        };

        // Which of ours each of them is.
        let mut free: Vec<&Known> = known.iter().filter(|k| k.home != Home::Here).collect();
        let mut ours: Vec<Option<i64>> = vec![None; list.len()];
        type Fits<'a> = &'a dyn Fn(&Known, &RemoteMailbox) -> bool;
        let matches: [Fits<'_>; 4] = [
            &|k, m| k.stable_id.is_some() && k.stable_id == m.stable_id && k.kind == m.kind,
            &|k, m| {
                k.home == Home::Former && k.role.is_some() && k.role == m.role && k.kind == m.kind
            },
            &|k, m| {
                matches!(k.home, Home::Server | Home::Former)
                    && k.remote_id == m.remote_id
                    && !is_hollow(k)
            },
            &|k, m| k.is_plan_for(m),
        ];
        for (step, fits) in matches.iter().enumerate() {
            for (i, m) in list
                .iter()
                .enumerate()
                .filter(|(i, _)| ours[*i].is_none())
                .collect::<Vec<_>>()
            {
                let mut found = free
                    .iter()
                    .enumerate()
                    .filter(|(_, k)| fits(k, m))
                    .map(|(at, _)| at);
                // An id that several have identifies none of them.
                let unique = |f: Fits<'_>, at: usize| {
                    step > 0 || list.iter().filter(|o| f(free[at], o)).count() == 1
                };
                if let (Some(at), more) = (found.next(), found.next())
                    && (step > 0 || more.is_none())
                    && unique(*fits, at)
                {
                    ours[i] = Some(free.swap_remove(at).id);
                }
            }
        }

        // Names can have been exchanged, so all that change are given up before any is taken.
        let kept: HashMap<i64, &RemoteMailbox> = ours
            .iter()
            .zip(&list)
            .filter_map(|(o, m)| Some(((*o)?, m)))
            .collect();
        for k in known.iter().filter(|k| k.home != Home::Here) {
            let renamed = kept.get(&k.id).is_some_and(|m| m.remote_id != k.remote_id);
            let taken = !kept.contains_key(&k.id) && seen.contains(&k.remote_id);
            if renamed || taken {
                self.conn
                    .prepare_cached("UPDATE mailbox SET remote_id = ?2 WHERE id = ?1")?
                    .execute(params![k.id, made_up(&format!("was {}", k.id))])?;
            }
        }
        // One that turns out to be the trash is wanted, even if nobody has subscribed to it.
        let inbox_name = list.iter().find(|m| m.role == inbox).map(|m| &m.remote_id);
        let is_usual = |m: &RemoteMailbox| {
            let said = m.path.last().and_then(|name| names::said_by(name));
            names::is_prominent(
                &m.path,
                m.parent.is_some() && m.parent.as_ref() == inbox_name,
            ) && said.is_some_and(|(role, _)| list.iter().all(|o| o.role != Some(role)))
        };
        let mut added = Vec::new();
        let mut ids: HashMap<&str, i64> = HashMap::new();
        for (position, (m, id)) in list.iter().zip(&ours).enumerate() {
            let id = match id {
                Some(id) => {
                    self.write_mailbox(*id, m, position as i64)?;
                    *id
                }
                None => {
                    let wanted = m.subscribed || m.role.is_some() || is_usual(m);
                    let id = self.create_mailbox(account, m, position as i64, wanted)?;
                    added.push(MailboxId(id));
                    id
                }
            };
            ids.insert(&m.remote_id, id);
        }
        for m in &list {
            let parent = m.parent.as_deref().and_then(|p| ids.get(p)).copied();
            self.conn
                .prepare_cached(
                    "UPDATE mailbox SET parent_id = ?2 WHERE id = ?1 AND parent_id IS NOT ?2",
                )?
                .execute(params![ids.get(m.remote_id.as_str()), parent])?;
        }
        self.boxes_changed();
        self.assign_roles(account)?;
        // What this list makes us keep is as new as what the user wants to have kept.
        for k in known.iter().filter(|k| !k.synced) {
            if self.boxes()?.get(k.id).is_some_and(|b| b.synced) {
                self.set_synced(k.id, true)?;
            }
        }
        let (retired, left): (Vec<&Known>, Vec<_>) = free
            .iter()
            .partition(|k| k.home == Home::Former || is_hollow(k));
        let is_missing = |k: &&&Known| k.home == Home::Server && !k.remote_id.starts_with("kw:");
        let missing = left
            .iter()
            .filter(is_missing)
            .map(|k| MailboxId(k.id))
            .collect();
        let retired: Vec<_> = retired.iter().map(|k| MailboxId(k.id)).collect();
        for id in &retired {
            self.retire_mailbox(id.0, report)?;
        }
        if self.boxes()?.is_drop_box(account) {
            use MailboxRole::{Archive, Drafts, Junk, Sent, Trash};
            // The server has none but the inbox. The others are there from the start all the same, so that
            // the account looks like any other, and old mail can be brought into them.
            for role in [Drafts, Sent, Archive, Junk, Trash] {
                self.ensure_role(account, role)?;
            }
        }
        // What has moved into a new mailbox is found by a sync of a scope that nobody has set yet.
        self.conn
            .prepare_cached("UPDATE account SET listed_at = iif(listed_at IS NULL OR ?2, NULL, ?3) WHERE id = ?1")?
            .execute(params![account, !added.is_empty(), self.now])?;
        Ok(Listed {
            added,
            missing,
            retired,
        })
    }

    fn reset_account(&mut self, account: i64) -> Res<()> {
        let boxes = self.boxes()?;
        let Some(info) = boxes.account(account) else {
            return Err(Error::not_found("This account no longer exists").into());
        };
        let tick = self.tick();
        self.conn
            .execute("DELETE FROM sync_scope WHERE account_id = ?1", [account])?;
        self.conn.execute(
            "UPDATE account SET listed_at = NULL WHERE id = ?1",
            [account],
        )?;
        self.conn
            .execute("UPDATE op SET busy = NULL WHERE account_id = ?1", [account])?;
        self.conn.execute(
            "UPDATE thread SET server_key = NULL WHERE account_id = ?1",
            [account],
        )?;
        if info.caps.drop_box {
            // Where the messages are was never the server's business.
            self.conn.execute(
                "UPDATE message SET remote_id = NULL, global_id = NULL, loose = 1 WHERE account_id = ?1",
                [account],
            )?;
            return Ok(());
        }
        self.conn.execute(
            "UPDATE mailbox SET home = ?2, stable_id = NULL, uidvalidity = NULL, made = 0
             WHERE account_id = ?1 AND home = 0 AND gone = 0",
            [account, Home::Former.number()],
        )?;
        // Where a message can be in several mailboxes, it waits in the one the user would look for
        // it first, and is seen in all of them until then.
        self.conn.execute(
            "UPDATE message SET loose = 1, uid = NULL, waiting = ?2, box_id = ifnull(box_id, (
                 SELECT p.mailbox_id FROM message_mailbox p JOIN mailbox b ON b.id = p.mailbox_id
                 WHERE p.message_id = message.id AND p.state & 1 AND b.home = ?3 AND (b.kind = 0 OR ?4)
                 ORDER BY ifnull(b.role, 100), b.id LIMIT 1))
             WHERE account_id = ?1 AND (loose = 0 OR waiting IS NOT NULL)",
            params![account, tick, Home::Former.number(), info.caps.multi_mailbox],
        )?;
        self.conn.execute(
            "UPDATE message SET waiting = NULL, gone_at = ?2 WHERE account_id = ?1 AND waiting IS NOT NULL AND box_id IS NULL",
            [account, self.now],
        )?;
        self.conn.execute(
            "UPDATE message SET remote_id = NULL, global_id = NULL, revision = NULL WHERE account_id = ?1",
            [account],
        )?;
        // The new server may not have the drafts. That does not mean that somebody has deleted them.
        // One that was never uploaded, or withdrawn, is not on any server.
        self.conn.execute(
            "UPDATE draft SET waits = ifnull(waits, ?2) WHERE account_id = ?1 AND phase = 0 AND uploaded_at IS NOT NULL",
            [account, self.now],
        )?;
        self.boxes_changed();
        Ok(())
    }

    fn require_account(&self, account: i64) -> Res<()> {
        if self
            .conn
            .prepare_cached("SELECT 1 FROM account WHERE id = ?1 AND removed = 0")?
            .exists([account])?
        {
            Ok(())
        } else {
            Err(Error::not_found("This account no longer exists").into())
        }
    }

    /// What nobody has subscribed to, such as thousands of public folders, is not `wanted`: it is shown and
    /// downloaded only on request.
    fn create_mailbox(
        &mut self,
        account: i64,
        m: &RemoteMailbox,
        position: i64,
        wanted: bool,
    ) -> Res<i64> {
        self.conn
            .prepare_cached(
                "INSERT INTO mailbox(account_id, remote_id, path, kind, position, hidden, synced, selectable, subscribed,
                   can_rename, can_delete)
                 VALUES(?1, ?2, '[]', 0, 0, ?3, ?4, 0, 0, 0, 0)",
            )?
            .execute(params![account, m.remote_id, !wanted, wanted && m.selectable])?;
        let id = self.conn.last_insert_rowid();
        self.write_mailbox(id, m, position)?;
        Ok(id)
    }

    /// Everything the server says about a mailbox, except its parent. One that was planned, or used on
    /// another server, stays what it is for if this one says nothing about that. Nobody could decide
    /// yet whether to keep what is in one that could not hold anything so far. One that somebody has
    /// subscribed to since is wanted after all: other programs make a mailbox first and subscribe to
    /// it then, and we may have asked in between.
    fn write_mailbox(&mut self, id: i64, m: &RemoteMailbox, position: i64) -> Res<()> {
        let is_kept = |c: &Connection| -> rusqlite::Result<bool> {
            c.prepare_cached("SELECT synced FROM mailbox WHERE id = ?1")?
                .query_row([id], |r| r.get(0))
        };
        let was_kept = is_kept(self.conn)?;
        self.conn
            .prepare_cached(
                "UPDATE mailbox SET remote_id = ?2, home = 0, stable_id = ?3, path = ?4, remote_role = ?5, kind = ?6,
                   remote_color = ?7, position = ?8, selectable = ?9, subscribed = ?10, can_rename = ?11,
                   can_delete = ?12, chosen_role = iif(home IN (1, 3) AND ?5 IS NULL, role, chosen_role),
                   hidden = iif(?10 AND NOT subscribed AND NOT synced, 0, hidden),
                   synced = iif(?9 AND (?10 AND NOT subscribed AND hidden OR NOT selectable AND (?10 OR ?5 IS NOT NULL)),
                     1, synced)
                 WHERE id = ?1",
            )?
            .execute(params![
                id,
                m.remote_id,
                m.stable_id,
                serde_json::to_string(&m.path)?,
                m.role.map(role_number),
                kind_number(m.kind),
                m.color,
                position,
                m.selectable,
                m.subscribed,
                m.can_rename,
                m.can_delete,
            ])?;
        if is_kept(self.conn)? != was_kept {
            // Something may have been moved into it already.
            self.renew_lists(BTreeSet::from([id]))?;
        }
        // If this one was planned, somebody has been faster.
        self.conn
            .prepare_cached("DELETE FROM op WHERE message_id = 0 AND kind = 7 AND to_box = ?1")?
            .execute([id])?;
        Ok(())
    }

    /// Take note of a mailbox outside of a complete list. Returns its id, and whether it is new on
    /// the server as far as we know. `None` if it is none for the user.
    pub fn learn_mailbox(&mut self, account: i64, m: RemoteMailbox) -> Res<Option<(i64, bool)>> {
        if !is_usable(&m.remote_id) {
            return Ok(None);
        }
        self.require_account(account)?;
        let m = tidy(m);
        let known = Known::load(self.conn, account)?;
        let parent = m
            .parent
            .as_ref()
            .and_then(|p| known.iter().find(|k| k.remote_id == *p))
            .map(|k| k.id);
        // A name can be given to something else, an id cannot, unless several have the same.
        let there = || known.iter().filter(|k| k.home == Home::Server);
        let mut same_id = there()
            .filter(|k| k.stable_id.is_some() && k.stable_id == m.stable_id && k.kind == m.kind);
        let by_id = same_id.next().filter(|_| same_id.next().is_none());
        let by_name = there().find(|k| k.remote_id == m.remote_id);
        let old = by_id.or(by_name);
        let is_new = old.is_none();
        if let Some(other) = by_name.filter(|k| old.is_some_and(|o| o.id != k.id)) {
            // It has another name by now, or it does not exist any more. The next list tells.
            self.conn
                .prepare_cached("UPDATE mailbox SET remote_id = ?2 WHERE id = ?1")?
                .execute(params![other.id, made_up(&format!("was {}", other.id))])?;
        }
        let id = match old.or_else(|| known.iter().find(|k| k.is_plan_for(&m))) {
            Some(k) => {
                let position = self
                    .conn
                    .prepare_cached("SELECT position FROM mailbox WHERE id = ?1")?
                    .query_row([k.id], |r| r.get(0))?;
                self.write_mailbox(k.id, &m, position)?;
                k.id
            }
            None => self.create_mailbox(account, &m, LAST, m.subscribed || m.role.is_some())?,
        };
        self.conn
            .prepare_cached("UPDATE mailbox SET parent_id = ?2 WHERE id = ?1")?
            .execute(params![id, parent])?;
        self.boxes_changed();
        self.assign_roles(account)?;
        Ok(Some((id, is_new)))
    }

    /// A mailbox that sync mentioned before we have seen it in a list.
    pub fn add_placeholder(
        &mut self,
        account: i64,
        remote_id: &str,
        multi: bool,
    ) -> Res<Option<i64>> {
        let label = remote_id
            .strip_prefix("kw:")
            .or_else(|| remote_id.strip_prefix("gl:"));
        let is_label = multi || label.is_some();
        let learnt = self.learn_mailbox(
            account,
            RemoteMailbox {
                remote_id: remote_id.to_owned(),
                path: vec![label.unwrap_or(remote_id).to_owned()],
                parent: None,
                stable_id: None,
                role: None,
                kind: if is_label {
                    MailboxKind::Label
                } else {
                    MailboxKind::Folder
                },
                selectable: true,
                subscribed: true,
                can_rename: false,
                can_delete: false,
                total: None,
                unread: None,
                color: None,
            },
        )?;
        Ok(learnt.map(|(id, _)| id))
    }

    /// Decide which mailbox is used for what: the user's choice, else what the server says, else what
    /// a name says. Each role belongs to one mailbox; if several claim it, the one that had it keeps it.
    fn assign_roles(&mut self, account: i64) -> Res<()> {
        let known = Known::load(self.conn, account)?;
        let mut holders: HashMap<i64, MailboxRole> = HashMap::new();
        for role in MailboxRole::ALL {
            let chosen = known.iter().find(|k| k.chosen_role == Some(role));
            // What cannot hold anything is no place for the mail that would go there.
            let holds = |k: &&Known| k.selectable || k.home != Home::Server;
            let mut said = known
                .iter()
                .filter(holds)
                .filter(|k| k.remote_role == Some(role) && k.chosen_role.is_none());
            let kept = said.clone().find(|k| k.role == Some(role));
            if let Some(k) = chosen.or(kept).or_else(|| said.next()) {
                holders.insert(k.id, role);
            }
        }
        // Whoever gives a message several labels means something of their own by them.
        if !self.boxes()?.is_multi(account) {
            let inbox = known
                .iter()
                .find(|k| k.remote_role == Some(MailboxRole::Inbox))
                .map(|k| k.id);
            let mut named: Vec<_> = known
                .iter()
                .filter(|k| k.home == Home::Server && k.kind == MailboxKind::Folder && k.selectable)
                .filter(|k| k.remote_role.is_none() && k.chosen_role.is_none())
                .filter(|k| {
                    names::is_prominent(&k.path, k.parent_id.is_some() && k.parent_id == inbox)
                })
                .filter_map(|k| Some((k, names::said_by(k.path.last()?)?)))
                .collect();
            named.sort_by_key(|(k, (role, rank))| (k.role != Some(*role), *rank, k.path.len()));
            for (k, (role, _)) in named {
                if holders.values().all(|r| *r != role) {
                    holders.insert(k.id, role);
                }
            }
        }
        let mut lists = BTreeSet::new();
        for k in known
            .iter()
            .filter(|k| holders.get(&k.id).copied() != k.role)
        {
            let role = holders.get(&k.id).map(|r| role_number(*r));
            for sql in [
                "UPDATE mailbox SET role = ?2 WHERE id = ?1",
                "UPDATE list_count SET role = ?2 WHERE mailbox_id = ?1",
            ] {
                self.conn
                    .prepare_cached(sql)?
                    .execute(params![k.id, role])?;
            }
            // Lists are found by role, and what is in the trash is counted differently.
            lists.extend([k.id, Virtual::Snoozed.id(account)]);
        }
        self.boxes_changed();
        self.renew_lists(lists)
    }

    /// Bring all conversations of these lists up to date, because what is true of the lists has
    /// changed. If they are too many for this transaction, [`Store::settle`] goes on.
    fn renew_lists(&mut self, lists: BTreeSet<i64>) -> Res<()> {
        let mut threads: HashSet<i64> = HashSet::new();
        for list in lists {
            self.conn
                .prepare_cached("SELECT thread_id FROM thread_mailbox WHERE mailbox_id = ?1")?
                .query_map([list], |r| r.get(0))?
                .try_for_each(|t| t.map(|t| _ = threads.insert(t)))?;
        }
        if threads.len() <= AT_ONCE {
            self.dirty.extend(threads);
        } else {
            let mut later = self
                .conn
                .prepare_cached("INSERT OR IGNORE INTO outdated(thread_id) VALUES(?1)")?;
            for t in threads {
                later.execute([t])?;
            }
        }
        Ok(())
    }

    fn set_mailbox_settings(&mut self, id: i64, s: &MailboxSettings) -> Res<()> {
        let boxes = self.boxes()?;
        let b = boxes.get(id).filter(|b| !b.gone).ok_or_else(no_mailbox)?;
        self.conn.execute(
            "UPDATE mailbox SET color = iif(?2 IS NULL, color, nullif(?2, '')), hidden = ifnull(?3, hidden)
             WHERE id = ?1",
            params![id, s.color.as_deref().map(|c| clip(c, 50)), s.hidden],
        )?;
        self.boxes_changed();
        if let Some(synced) = s.synced.filter(|v| *v != b.synced) {
            self.set_synced(id, synced)?;
        }
        if let Some(role) = s.role {
            use MailboxRole as R;
            if !matches!(role, R::Archive | R::Drafts | R::Sent | R::Trash | R::Junk)
                || b.role == Some(R::Inbox)
            {
                return Err(Error::invalid("This mailbox cannot be used for that").into());
            }
            self.conn.execute(
                "UPDATE mailbox SET chosen_role = iif(id = ?1, ?3, NULL)
                 WHERE account_id = ?2 AND (id = ?1 OR chosen_role = ?3)",
                params![id, b.account, role_number(role)],
            )?;
            self.assign_roles(b.account)?;
        }
        Ok(())
    }

    /// Keep what is in a mailbox on this device from now on, or not any more. Then everything that
    /// has been seen in it until now can go.
    fn set_synced(&mut self, id: i64, synced: bool) -> Res<()> {
        let boxes = self.boxes()?;
        let account = boxes.get(id).ok_or_else(no_mailbox)?.account;
        if !synced && boxes.is_drop_box(account) {
            return Err(Error::unsupported(
                "The mail of this account is nowhere but on this device",
            )
            .into());
        }
        let tick = self.tick();
        self.conn
            .prepare_cached("UPDATE mailbox SET synced = ?2, sweep_to = iif(?2, NULL, ?3), made = 0 WHERE id = ?1")?
            .execute(params![id, synced, tick])?;
        self.boxes_changed();
        self.forget_mailbox_state(account, MailboxId(id), synced)?;
        // Some lists show only what is kept.
        self.renew_lists(BTreeSet::from([id]))
    }

    /// The mailbox with this role. If there is none, it is made up now, and created on the server
    /// before the first message is moved there.
    pub fn ensure_role(&mut self, account: i64, role: MailboxRole) -> Res<i64> {
        let boxes = self.boxes()?;
        let Some(info) = boxes.account(account) else {
            return Err(Error::not_found("This account no longer exists").into());
        };
        if let Some(id) = info.role(role) {
            return Ok(id);
        }
        let name = match role {
            MailboxRole::Inbox => "Inbox",
            MailboxRole::Archive => "Archive",
            MailboxRole::Drafts => "Drafts",
            MailboxRole::Sent => "Sent",
            MailboxRole::Trash => "Trash",
            MailboxRole::Junk => "Junk",
            MailboxRole::All | MailboxRole::Flagged | MailboxRole::Important => "",
        };
        let home = if info.caps.drop_box {
            Home::Here
        } else {
            Home::Planned
        };
        if name.is_empty() || home == Home::Planned && !info.caps.create_mailboxes {
            return Err(Error::unsupported("This account has no mailbox for that").into());
        }
        let kind = if info.caps.multi_mailbox {
            MailboxKind::Label
        } else {
            MailboxKind::Folder
        };
        self.conn.execute(
            "INSERT INTO mailbox(account_id, remote_id, home, path, role, remote_role, kind, position, selectable,
               subscribed, can_rename, can_delete)
             VALUES(?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7, 1, 1, 0, 0)",
            params![
                account,
                made_up(role.as_str()),
                home.number(),
                serde_json::to_string(&[name])?,
                role_number(role),
                kind_number(kind),
                LAST,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        if home == Home::Planned {
            self.add_op(account, 0, &Intent::Create { mailbox: id }, None)?;
        }
        self.boxes_changed();
        Ok(id)
    }

    /// The server has created a planned mailbox.
    pub fn mailbox_created(&mut self, id: i64, m: RemoteMailbox) -> Res<()> {
        let boxes = self.boxes()?;
        let Some(plan) = boxes.get(id).filter(|b| b.home == Home::Planned) else {
            return Ok(());
        };
        let (account, role) = (plan.account, plan.role);
        let m = tidy(m);
        let taken = boxes
            .account(account)
            .and_then(|a| a.remote(&m.remote_id))
            .filter(|other| *other != id);
        if let Some(other) = taken {
            // It existed under this name all along, but nobody had told us what it is for.
            self.redirect(account, id, other)?;
            self.conn.execute(
                "UPDATE mailbox SET chosen_role = ?2 WHERE id = ?1 AND role IS NULL",
                params![other, role.map(role_number)],
            )?;
            self.conn
                .execute("DELETE FROM mailbox WHERE id = ?1", [id])?;
        } else {
            let position =
                self.conn
                    .query_row("SELECT position FROM mailbox WHERE id = ?1", [id], |r| {
                        r.get(0)
                    })?;
            self.write_mailbox(id, &m, position)?;
            self.conn
                .execute("UPDATE mailbox SET made = 1 WHERE id = ?1", [id])?;
        }
        self.boxes_changed();
        self.assign_roles(account)
    }

    /// What is still to be done to a message with one mailbox is to be done with another.
    fn redirect_message(&mut self, message: i64, from: i64, to: i64) -> Res<()> {
        let swap = |m: &i64| if *m == from { to } else { *m };
        for q in self.queued(message)? {
            let new = match &q.intent {
                Intent::Labels { add, remove } => Intent::Labels {
                    add: swapped(add, from, to),
                    remove: swapped(remove, from, to),
                },
                Intent::Move { from, to } => Intent::Move {
                    from: swap(from),
                    to: swap(to),
                },
                Intent::Delete { from } => Intent::Delete { from: swap(from) },
                Intent::Append { to } => Intent::Append { to: swap(to) },
                other => other.clone(),
            };
            if new != q.intent {
                self.change_op(q.id, &new)?;
                self.stale(message);
            }
        }
        Ok(())
    }

    /// Everything that was to go to one mailbox goes to another.
    fn redirect(&mut self, account: i64, from: i64, to: i64) -> Res<()> {
        for m in self.messages_with_ops(account)? {
            self.redirect_message(m, from, to)?;
        }
        // Undo has to find it, too.
        let logged = self
            .conn
            .prepare(
                "SELECT action_id, message_id, entered, \"left\" FROM action_message
                 WHERE EXISTS (SELECT 1 FROM json_each(entered) WHERE value = ?1)
                    OR EXISTS (SELECT 1 FROM json_each(\"left\") WHERE value = ?1)",
            )?
            .query_map([from], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<Vec<(i64, i64, String, String)>>>()?;
        for (action, message, entered, left) in logged {
            let fix = |json: &str| -> Res<String> {
                Ok(serde_json::to_string(&swapped(
                    &serde_json::from_str::<Vec<i64>>(json)?,
                    from,
                    to,
                ))?)
            };
            self.conn.execute(
                "UPDATE action_message SET entered = ?3, \"left\" = ?4 WHERE action_id = ?1 AND message_id = ?2",
                params![action, message, fix(&entered)?, fix(&left)?],
            )?;
        }
        Ok(())
    }

    fn messages_with_ops(&self, account: i64) -> Res<Vec<i64>> {
        Ok(self
            .conn
            .prepare(
                "SELECT DISTINCT message_id FROM op WHERE account_id = ?1 AND kind IN (2, 3, 4, 5)",
            )?
            .query_map([account], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Nothing can be put into this mailbox any more. Returns the actions and messages for which
    /// that was planned, and which are given up.
    fn forget_target(&mut self, account: i64, id: i64) -> Res<Vec<(Option<i64>, i64)>> {
        let mut out = Vec::new();
        for m in self.messages_with_ops(account)? {
            for q in self.queued(m)? {
                match &q.intent {
                    // It was to go there instead of where it is, so it stays where it is.
                    Intent::Labels { add, .. } if add.contains(&id) => {
                        self.drop_op(q.id)?;
                        out.push((q.action, m));
                    }
                    Intent::Move { to, .. } if *to == id => {
                        self.drop_op(q.id)?;
                        out.push((q.action, m));
                    }
                    Intent::Labels { add, remove } if remove.contains(&id) => {
                        let remove: Vec<i64> =
                            remove.iter().copied().filter(|b| *b != id).collect();
                        if add.is_empty() && remove.is_empty() {
                            self.drop_op(q.id)?;
                        } else {
                            self.change_op(
                                q.id,
                                &Intent::Labels {
                                    add: add.clone(),
                                    remove,
                                },
                            )?;
                        }
                    }
                    // The message exists only here. It has to go somewhere the user can see it.
                    Intent::Append { to } if *to == id => {
                        let boxes = self.boxes()?;
                        let role = |r| {
                            boxes
                                .account(account)
                                .and_then(|a| a.role(r))
                                .filter(|m| *m != id)
                        };
                        let first = if crate::drafts::draft_of(self.conn, m)?.is_some() {
                            [MailboxRole::Drafts, MailboxRole::Inbox]
                        } else {
                            [MailboxRole::Sent, MailboxRole::Archive]
                        };
                        let refuge = first.into_iter().chain([MailboxRole::Inbox]).find_map(role);
                        if let Some(to) = refuge {
                            self.change_op(q.id, &Intent::Append { to })?;
                        }
                    }
                    _ => continue,
                }
                self.stale(m);
            }
        }
        Ok(out)
    }

    /// The server refuses to create a planned mailbox.
    pub fn abandon_mailbox(&mut self, id: i64) -> Res<Vec<(Option<i64>, i64)>> {
        let boxes = self.boxes()?;
        let Some(b) = boxes.get(id).filter(|b| b.home == Home::Planned) else {
            return Ok(Vec::new());
        };
        let affected = self.forget_target(b.account, id)?;
        // Before it is deleted, so that everything that showed it is still found.
        self.flush()?;
        self.conn
            .execute("DELETE FROM mailbox WHERE id = ?1", [id])?;
        self.conn
            .execute("DELETE FROM list_count WHERE mailbox_id = ?1", [id])?;
        self.boxes_changed();
        Ok(affected)
    }

    /// Hide a mailbox and give up on what was to be put there.
    fn retire_mailbox(&mut self, id: i64, report: &mut Report) -> Res<()> {
        let boxes = self.boxes()?;
        let Some(b) = boxes.get(id).filter(|b| !b.gone) else {
            return Ok(());
        };
        // The name is free for a new mailbox.
        self.conn.execute(
            "UPDATE mailbox SET gone = 1, remote_id = ?2, stable_id = NULL, chosen_role = NULL, remote_role = NULL
             WHERE id = ?1",
            params![id, made_up(&format!("was {id}"))],
        )?;
        let gone = Error::not_found("It does not exist on the server any more");
        for (action, message) in self.forget_target(b.account, id)? {
            if let Some(row) = self.row(message)? {
                report.refuse(action, row.thread, &gone);
            }
        }
        self.conn.execute(
            "DELETE FROM sync_scope WHERE account_id = ?1 AND mailboxes = json_array(?2)",
            [b.account, id],
        )?;
        self.conn.execute(
            "UPDATE sync_scope SET mailboxes = (SELECT json_group_array(value) FROM json_each(mailboxes) WHERE value <> ?2)
             WHERE account_id = ?1 AND EXISTS (SELECT 1 FROM json_each(mailboxes) WHERE value = ?2)",
            [b.account, id],
        )?;
        self.boxes_changed();
        self.assign_roles(b.account)
    }

    /// Show a message elsewhere, and have it taken out of this mailbox.
    fn vacate(&mut self, message: i64, id: i64) -> Res<()> {
        let Some(row) = self.row(message)? else {
            return Ok(());
        };
        let mut to = row.shown();
        if !to.at.remove(&id) {
            return Ok(());
        }
        let boxes = self.boxes()?;
        let multi = boxes.is_multi(row.account);
        if !to.at.iter().any(|m| multi || boxes.is_folder(*m)) {
            to.at
                .insert(self.ensure_role(row.account, MailboxRole::Trash)?);
        }
        self.aim(&row, &to, None)
    }

    /// A mailbox is gone. The message may have been moved elsewhere before.
    fn leave_mailbox(&mut self, row: &crate::rows::Row, id: i64) -> Res<()> {
        let mut rest = row.truth().at;
        if !rest.remove(&id) {
            return Ok(());
        }
        let boxes = self.boxes()?;
        let multi = boxes.is_multi(row.account);
        let here = row.uid.map(|(m, _)| m).or(row.waiting.map(|(_, m)| m));
        if here == Some(id) || !rest.iter().any(|m| multi || boxes.is_folder(*m)) {
            self.lose_address(row.id)
        } else {
            self.set_places(row, &rest)
        }
    }

    /// The messages of one label turn out to have another one.
    fn relabel(&mut self, message: i64, from: i64, to: i64) -> Res<()> {
        // First, or what the user has taken out of the one label would seem to be done already.
        self.redirect_message(message, from, to)?;
        let Some(row) = self.row(message)? else {
            return Ok(());
        };
        let mut at = row.truth().at;
        if at.remove(&from) {
            at.insert(to);
            self.set_places(&row, &at)?;
        }
        Ok(())
    }

    /// Two labels turn out to be the same one, which goes on under one of their ids.
    fn absorb(&mut self, account: i64, twin: i64, id: i64) -> Res<()> {
        let rest = self
            .conn
            .prepare("SELECT message_id FROM message_mailbox WHERE mailbox_id = ?1")?
            .query_map([twin], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        for m in rest {
            self.relabel(m, twin, id)?;
        }
        self.redirect(account, twin, id)?;
        // Before it is deleted, so that everything that showed it is still found.
        self.flush()?;
        self.conn
            .execute("DELETE FROM mailbox WHERE id = ?1", [twin])?;
        self.conn
            .execute("DELETE FROM list_count WHERE mailbox_id = ?1", [twin])?;
        self.boxes_changed();
        Ok(())
    }

    fn rename_mailbox(&mut self, id: i64, outcome: OpOutcome) -> Res<()> {
        let boxes = self.boxes()?;
        let Some(account) = boxes.get(id).filter(|b| !b.gone).map(|b| b.account) else {
            return Err(no_mailbox().into());
        };
        let new = outcome.mailbox.map(tidy);
        if let Some(m) = &new
            && let Some(twin) = twin_of(self.conn, id, &m.remote_id)?
        {
            self.absorb(account, twin, id)?;
        }
        let known = Known::load(self.conn, account)?;
        let Some(old) = known.iter().find(|k| k.id == id) else {
            return Ok(());
        };
        let mut names: HashMap<i64, String> = HashMap::new();
        for (from, to) in outcome.renamed.into_iter().filter(|(_, to)| is_usable(to)) {
            if let Some(k) = known
                .iter()
                .find(|k| k.home == Home::Server && k.remote_id == from)
            {
                names.insert(k.id, to);
            }
        }
        if let Some(m) = &new {
            names.insert(id, m.remote_id.clone());
        }
        // A name can go from one to the next, so all are given up before any is taken.
        for temporary in [true, false] {
            for (id, name) in &names {
                let name = if temporary {
                    made_up(&format!("was {id}"))
                } else {
                    name.clone()
                };
                let taken =
                    "SELECT 1 FROM mailbox WHERE account_id = ?1 AND remote_id = ?2 AND id <> ?3";
                if self
                    .conn
                    .prepare_cached(taken)?
                    .exists(params![account, name, id])?
                {
                    return Err(
                        Error::protocol("The server uses the same name for two mailboxes").into(),
                    );
                }
                self.conn
                    .prepare_cached("UPDATE mailbox SET remote_id = ?2 WHERE id = ?1")?
                    .execute(params![id, name])?;
            }
        }
        if let Some(m) = new {
            let parent = m.parent.as_ref().and_then(|p| {
                known
                    .iter()
                    .find(|k| names.get(&k.id).unwrap_or(&k.remote_id) == p)
                    .map(|k| k.id)
            });
            self.conn.execute(
                "UPDATE mailbox SET path = ?2, parent_id = ?3, stable_id = ifnull(?4, stable_id) WHERE id = ?1",
                params![id, serde_json::to_string(&m.path)?, parent, m.stable_id],
            )?;
            for k in known
                .iter()
                .filter(|k| k.path.len() > old.path.len() && k.path.starts_with(&old.path))
            {
                let path: Vec<&String> = m
                    .path
                    .iter()
                    .chain(k.path.iter().skip(old.path.len()))
                    .collect();
                self.conn.execute(
                    "UPDATE mailbox SET path = ?2 WHERE id = ?1",
                    params![k.id, serde_json::to_string(&path)?],
                )?;
            }
        }
        self.boxes_changed();
        Ok(())
    }
}
