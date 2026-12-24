//! Local changes on their way to the server.
//!
//! Operations of one message are carried out in order, one at a time. Until one has been sent it is
//! only a plan: [`Work::aim`] changes it when the user changes their mind, so archiving a message and
//! moving it back leaves nothing to do. Once it was handed out it may have happened, whatever we
//! hear afterwards. From then on it is never changed, and later wishes queue up behind it.
//!
//! An answer is about single messages, never about the whole operation: 499 of 500 may have worked.

use crate::Store;
use crate::content::{Owner, RAW};
use crate::db::{Commit, Lane};
use crate::fault::{Res, damaged};
use crate::files::StoredFile;
use crate::message::traits;
use crate::overlay::{Intent, Op, State, fold, relocate, route};
use crate::rows::{Row, Spot};
use crate::work::{Changes, Home, Work, flags};
use pr_types::api::Action;
use pr_types::{
    AccountId, Error, ErrorKind, Flags, MailboxId, MailboxKind, MailboxRole, MessageId, OpOutcome,
    RemoteOp, RemoteRef, Result, ThreadId, Timestamp,
};
use rusqlite::{OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

/// What to do next for an account.
#[derive(Debug, Default)]
pub struct NextOperation {
    /// To be carried out now, and answered with [`Store::complete`] or [`Store::fail`].
    pub operation: Option<Operation>,
    /// If there is no operation: mailboxes to be synchronised before the rest can be sent. They
    /// contain changed messages whose address we do not know, for example because they have just
    /// been moved there. No scope covers a mailbox that is not kept on this device: fetch its
    /// newest messages instead, and see [`Store::looked_into`]. When both are empty, there is
    /// nothing to do.
    pub sync_first: Vec<MailboxId>,
}

/// A change to carry out on the server, for one or more messages.
#[derive(Debug)]
pub struct Operation {
    account: i64,
    /// Tick under which it was handed out. An answer counts only while the queue still says so.
    attempt: i64,
    retry: bool,
    kind: Kind,
    items: Vec<Item>,
}

#[derive(Debug)]
struct Item {
    op: i64,
    message: i64,
    /// `None` for an upload.
    at: Option<RemoteRef>,
    /// The version we know, where it matters.
    revision: Option<String>,
    /// Since when an earlier attempt may have carried it out.
    sent: Option<i64>,
}

#[derive(Debug)]
enum Kind {
    Flags {
        add: Flags,
        remove: Flags,
    },
    Labels {
        add: Vec<Place>,
        remove: Vec<Place>,
    },
    Move {
        from: Place,
        to: Place,
    },
    Delete,
    /// A draft, as long as it still is one and in this mailbox.
    DeleteDraft {
        mailbox: Place,
    },
    Append(Box<Upload>),
    Create {
        mailbox: i64,
        name: String,
        parent: Option<String>,
        kind: MailboxKind,
    },
}

/// A mailbox, by its local id and by the one the server uses.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    id: i64,
    remote_id: String,
}

#[derive(Debug)]
struct Upload {
    to: Place,
    file: StoredFile,
    flags: Flags,
    date: Timestamp,
    message_id: String,
    /// The version it replaces.
    replace: Option<(RemoteRef, Option<String>)>,
}

/// What an [`Operation`] does, for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    /// Read, starred and the like.
    Flags,
    /// Labels.
    Labels,
    /// Into another mailbox.
    Move,
    /// For good.
    Delete,
    /// Upload a message, such as a draft.
    Upload,
    /// Create a mailbox that an action needed.
    CreateMailbox,
}

impl Operation {
    /// The account it belongs to.
    pub fn account_id(&self) -> AccountId {
        AccountId(self.account)
    }

    /// What it does.
    pub fn kind(&self) -> OperationKind {
        match self.kind {
            Kind::Flags { .. } => OperationKind::Flags,
            Kind::Labels { .. } => OperationKind::Labels,
            Kind::Move { .. } => OperationKind::Move,
            Kind::Delete | Kind::DeleteDraft { .. } => OperationKind::Delete,
            Kind::Append(_) => OperationKind::Upload,
            Kind::Create { .. } => OperationKind::CreateMailbox,
        }
    }

    /// The numbers of its parts in the queue, for [`Store::next_operation_except`].
    pub fn ids(&self) -> Vec<i64> {
        self.items.iter().map(|i| i.op).collect()
    }

    /// The messages it changes.
    pub fn message_ids(&self) -> Vec<MessageId> {
        self.items
            .iter()
            .filter(|i| i.message != 0)
            .map(|i| MessageId(i.message))
            .collect()
    }

    /// An earlier attempt may have worked. For [`pr_types::MailProvider::apply`].
    pub fn retry(&self) -> bool {
        self.retry
    }

    /// What to pass to [`pr_types::MailProvider::apply`].
    pub fn remote(&self) -> RemoteOp<'_> {
        let refs = || {
            self.items
                .iter()
                .filter_map(|i| i.at.clone())
                .collect::<Vec<_>>()
        };
        let names = |l: &[Place]| l.iter().map(|p| p.remote_id.clone()).collect::<Vec<_>>();
        match &self.kind {
            Kind::Flags { add, remove } => RemoteOp::SetFlags {
                refs: refs(),
                add: *add,
                remove: *remove,
            },
            Kind::Labels { add, remove } => RemoteOp::SetLabels {
                refs: refs(),
                add: names(add),
                remove: names(remove),
            },
            Kind::Move { from, to } => RemoteOp::Move {
                refs: refs(),
                from: from.remote_id.clone(),
                to: to.remote_id.clone(),
            },
            Kind::Delete => RemoteOp::Delete { refs: refs() },
            Kind::DeleteDraft { mailbox } => RemoteOp::DeleteDrafts {
                mailbox: mailbox.remote_id.clone(),
                drafts: self
                    .items
                    .iter()
                    .filter_map(|i| Some((i.at.clone()?, i.revision.clone())))
                    .collect(),
            },
            Kind::Append(u) => RemoteOp::Append {
                mailbox: u.to.remote_id.clone(),
                message: &u.file,
                flags: u.flags,
                received_at: Some(u.date),
                message_id: u.message_id.clone(),
                replace: u.replace.clone(),
            },
            Kind::Create {
                name, parent, kind, ..
            } => RemoteOp::CreateMailbox {
                name: name.clone(),
                parent: parent.clone(),
                kind: *kind,
            },
        }
    }
}

impl Kind {
    /// Whether messages with these two can share one call.
    fn joins(&self, other: &Kind) -> bool {
        match (self, other) {
            (Self::Flags { add, remove }, Self::Flags { add: a, remove: r }) => {
                (add, remove) == (a, r)
            }
            (Self::Labels { add, remove }, Self::Labels { add: a, remove: r }) => {
                (add, remove) == (a, r)
            }
            (Self::Move { from, to }, Self::Move { from: f, to: t }) => (from, to) == (f, t),
            (Self::Delete, Self::Delete) => true,
            (Self::DeleteDraft { mailbox }, Self::DeleteDraft { mailbox: m }) => mailbox == m,
            _ => false,
        }
    }
}

/// What became of an operation.
#[derive(Debug, Default)]
pub struct Answer {
    /// What looks different now.
    pub changes: Changes,
    /// Changes that were given up and taken back on the screen. The user should hear about them:
    /// [`pr_types::api::AppEvent::ActionFailed`].
    pub refused: Vec<Refused>,
    /// Something is wrong that time may cure: let the queue rest for this long, or for a moment if
    /// it is zero. What else stays in the queue is handed out again when that makes sense.
    pub rest: Option<Duration>,
}

/// A change the server did not want.
#[derive(Debug, Clone)]
pub struct Refused {
    /// What the user had done. `None` if it was not an action, but the upload of a message, which
    /// stays visible and is tried again after the next start.
    pub action: Option<Action>,
    /// The conversations it concerns.
    pub thread_ids: Vec<ThreadId>,
    /// Why.
    pub error: Error,
}

/// Messages per operation. Servers limit the length of a command.
const MAX_REFS: usize = crate::portion(500);
/// After errors that say nothing about whether trying again makes sense.
const MAX_FAILURES: i64 = 5;
/// Operations looked at to fill up a group.
const MAX_SCAN: usize = 2000;
const PAGE: usize = crate::portion(500);

/// A row of `op`.
#[derive(Debug, Clone)]
pub(crate) struct Queued {
    pub id: i64,
    pub message: i64,
    pub action: Option<i64>,
    pub intent: Intent,
    pub replaces: Option<i64>,
    pub sent: Option<i64>,
    pub busy: Option<i64>,
    hold: Option<i64>,
    failures: i64,
    max_refs: Option<i64>,
}

impl Queued {
    /// It may have happened.
    pub fn committed(&self) -> bool {
        self.busy.is_some() || self.sent.is_some()
    }
    /// Unsent changes to where a message is or how it is marked. They can be combined.
    fn is_plan(&self) -> bool {
        !self.committed()
            && matches!(
                self.intent,
                Intent::Flags { .. } | Intent::Labels { .. } | Intent::Move { .. }
            )
    }
    fn op(&self) -> Op {
        Op {
            id: self.id,
            intent: self.intent.clone(),
            busy: self.busy.is_some(),
            sent: self.sent,
        }
    }
    /// It has to wait for a sync that began after this tick.
    fn held_since(&self) -> Option<i64> {
        self.hold.filter(|h| *h > 0)
    }
    fn limit(&self) -> usize {
        self.max_refs
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(MAX_REFS)
            .clamp(1, MAX_REFS)
    }
}

/// Not for a message that is kept here on purpose, such as a draft that was changed again: whatever is
/// queued for it waits for an upload that never happens.
pub(crate) const LEAVES: &str =
    "NOT EXISTS (SELECT 1 FROM op p WHERE p.message_id = o.message_id AND p.parked = 2)";

/// The first in the queue of its message, and none of those that rest (`?2`).
const IN_TURN: &str =
    "o.parked = 0 AND o.kind <> 6 AND o.id NOT IN (SELECT value FROM json_each(?2))
     AND (o.message_id = 0
       OR NOT EXISTS (SELECT 1 FROM op p WHERE p.message_id = o.message_id AND p.id < o.id))";

const COLUMNS: &str = "o.id, o.message_id, o.action_id, o.kind, o.add_flags, o.del_flags, o.add_boxes, o.del_boxes, \
                       o.from_box, o.to_box, o.replaces, o.sent, o.busy, o.hold, o.failures, o.max_refs";

fn read_op(r: &rusqlite::Row<'_>) -> Res<Queued> {
    let boxes = |i: usize| -> Res<Vec<i64>> {
        let json = r.get_ref(i)?.as_str().map_err(|_| damaged())?;
        // By far the most operations have none.
        if json == "[]" {
            Ok(Vec::new())
        } else {
            Ok(serde_json::from_str(json)?)
        }
    };
    let (kind, from, to): (i64, Option<i64>, Option<i64>) = (r.get(3)?, r.get(8)?, r.get(9)?);
    let intent = match (kind, from, to) {
        (1, ..) => Intent::Flags {
            add: flags(r.get(4)?),
            remove: flags(r.get(5)?),
        },
        (2, ..) => Intent::Labels {
            add: boxes(6)?,
            remove: boxes(7)?,
        },
        (3, Some(from), Some(to)) => Intent::Move { from, to },
        (4, Some(from), _) => Intent::Delete { from },
        (5, _, Some(to)) => Intent::Append { to },
        (6, ..) => Intent::Replaced,
        (7, _, Some(mailbox)) => Intent::Create { mailbox },
        _ => return Err(damaged().into()),
    };
    Ok(Queued {
        id: r.get(0)?,
        message: r.get(1)?,
        action: r.get(2)?,
        intent,
        replaces: r.get(10)?,
        sent: r.get(11)?,
        busy: r.get(12)?,
        hold: r.get(13)?,
        failures: r.get(14)?,
        max_refs: r.get(15)?,
    })
}

impl Store {
    /// Take the next change of an account from the queue. From now on it counts as tried, and that
    /// is on disk before this returns.
    ///
    /// Carry it out and report the result before synchronising the account or asking for another
    /// one. To ask again without an answer means that the result is not known, and hands the same
    /// one out as a retry.
    pub async fn next_operation(&self, account: AccountId) -> Result<NextOperation> {
        self.next_operation_except(account, Vec::new()).await
    }

    /// [`Store::next_operation`] without these parts of earlier ones, see [`Operation::ids`]: they rest
    /// for now, and what is queued behind them for the same messages rests with them. For a change that
    /// the server does not want to carry out at the moment, while it has nothing against others.
    pub async fn next_operation_except(
        &self,
        account: AccountId,
        resting: Vec<i64>,
    ) -> Result<NextOperation> {
        let resting =
            serde_json::to_string(&resting).map_err(|_| Error::internal("a list of numbers"))?;
        let (id, except) = (account.0, resting.clone());
        // Usually there is none, and then nothing should be written.
        let any = self
            .read(Lane::Normal, move |c| {
                let sql =
                    format!("SELECT 1 FROM op o WHERE o.account_id = ?1 AND {IN_TURN} LIMIT 1");
                Ok(c.prepare_cached(&sql)?.exists(params![id, except])?)
            })
            .await?;
        if !any {
            return Ok(NextOperation::default());
        }
        let mut search = Search::default();
        loop {
            let resting = resting.clone();
            let step = move |w: &mut Work<'_>| w.next_operation(id, &resting, search);
            match self.write(Lane::Normal, Commit::Durable, step).await? {
                Looked::Done(next) => return Ok(next),
                Looked::On(rest) => search = rest,
            }
        }
    }

    /// The server has not let us read these mailboxes for a while, although it is there. Give up what is
    /// queued for messages that wait for news from them: for a new address, or for the certainty that an
    /// earlier attempt has not worked. Everything that is queued for such a message is taken back, and
    /// the message goes on waiting.
    ///
    /// `older`: only older mail cannot be read. What the next sync can still tell is waited for. Each
    /// mailbox stands for all that are read together with it.
    pub async fn give_up_waiting(
        &self,
        account: AccountId,
        mailboxes: Vec<MailboxId>,
        older: bool,
        error: &Error,
    ) -> Result<Answer> {
        // Usually nobody waits.
        let any = self
            .read(Lane::Normal, move |c| {
                let sql = "SELECT 1 FROM op o WHERE o.account_id = ?1 AND o.parked = 0
                             AND (o.hold > 0 OR EXISTS (SELECT 1 FROM message m
                                                        WHERE m.id IN (o.message_id, o.replaces) AND m.waiting IS NOT NULL))
                           LIMIT 1";
                Ok(c.prepare_cached(sql)?.exists([account.0])?)
            })
            .await?;
        if !any {
            return Ok(Answer::default());
        }
        let error = error.clone();
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let mut report = Report::default();
            let silent = w.read_together(account.0, &mailboxes)?;
            w.give_up_waiting(account.0, &silent, older, &error, &mut report)?;
            w.answer(report)
        })
        .await
    }

    /// The server has carried out an operation, at least for some of the messages.
    pub async fn complete(&self, op: Operation, outcome: OpOutcome) -> Result<Answer> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let mut report = Report::default();
            w.complete(&op, &outcome, &mut report)?;
            w.answer(report)
        })
        .await
    }

    /// An operation has not worked, or we did not learn whether it has.
    pub async fn fail(&self, op: Operation, error: &Error) -> Result<Answer> {
        let error = error.clone();
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let mut report = Report::default();
            for item in &op.items {
                if let Some(q) = w.under_way(&op, item)? {
                    w.failed(&op, item, &q, &error, op.items.len(), &mut report)?;
                }
            }
            w.answer(report)
        })
        .await
    }

    /// What is queued, and where the sync stands. The tests of the engine print it when two sides differ. It
    /// names mail, so the finished program does not have it.
    #[cfg(debug_assertions)]
    pub async fn explain(&self, account: AccountId) -> Result<Vec<String>> {
        self.read(Lane::Normal, move |c| {
            let mut out = Vec::new();
            let mut s = c.prepare(
                "SELECT json_object('op', o.id, 'kind', o.kind, 'add', o.add_boxes, 'del', o.del_boxes, 'from', o.from_box, 'to', o.to_box, 'flags', o.add_flags || '-' || o.del_flags, 'hold', o.hold, 'sent', o.sent, 'failures', o.failures, 'parked', o.parked,
                   'msg', o.message_id, 'subject', m.subject, 'remote_id', m.remote_id, 'box', m.box_id, 'uid', m.uid, 'loose', m.loose, 'waiting', m.waiting, 'gone_at', m.gone_at,
                   'places', (SELECT group_concat(mailbox_id) FROM message_mailbox p WHERE p.message_id = m.id))
                 FROM op o LEFT JOIN message m ON m.id = o.message_id WHERE o.account_id = ?1 ORDER BY o.id")?;
            for r in s.query_map([account.0], |r| r.get::<_, String>(0))? { out.push(r?); }
            let mut s = c.prepare("SELECT json_object('mailbox', id, 'name', remote_id, 'passed', passed, 'seen', seen, 'home', home, 'synced', synced) FROM mailbox WHERE account_id = ?1")?;
            for r in s.query_map([account.0], |r| r.get::<_, String>(0))? { out.push(r?); }
            let mut s = c.prepare("SELECT json_object('scope', scope, 'mailboxes', mailboxes, 'base', base, 'complete', complete, 'running', running) FROM sync_scope WHERE account_id = ?1")?;
            for r in s.query_map([account.0], |r| r.get::<_, String>(0))? { out.push(r?); }
            Ok(out)
        })
        .await
    }

    /// Number of changes that have not reached the server, for one account or all of them. What was
    /// refused does not count, and neither does what is queued for messages that have disappeared.
    pub async fn queued_operations(&self, account: Option<AccountId>) -> Result<u32> {
        self.read(Lane::Normal, move |c| {
            Ok(c.prepare_cached(&format!(
                "SELECT count(*) FROM op o WHERE kind <> 6 AND parked = 0 AND {LEAVES} AND account_id = ifnull(?1, account_id)
                   AND NOT EXISTS (SELECT 1 FROM message WHERE id = o.message_id AND gone_at IS NOT NULL)",
            ))?
            .query_row([account.map(|a| a.0)], |r| r.get(0))?)
        })
        .await
    }
}

/// How far the search for the next operation has come. Thousands can wait for the same sync, and while they are
/// looked through, the user wants to do something else. So there are pauses in it until one is found.
#[derive(Debug, Default)]
pub(crate) struct Search {
    after: i64,
    sync_first: BTreeSet<i64>,
    /// Some were not needed any more, so what was behind them may be possible now.
    dropped: bool,
}

#[derive(Debug)]
pub(crate) enum Looked {
    Done(NextOperation),
    On(Search),
}

/// What has to be told about an operation.
#[derive(Debug, Default)]
pub(crate) struct Report {
    /// By action.
    refused: BTreeMap<Option<i64>, (BTreeSet<i64>, Option<Error>)>,
    rest: Option<Duration>,
}

impl Report {
    pub fn refuse(&mut self, action: Option<i64>, thread: i64, error: &Error) {
        let entry = self.refused.entry(action).or_default();
        entry.0.insert(thread);
        entry.1.get_or_insert_with(|| error.clone());
    }
}

/// How sure an error makes us that nothing was changed. If it could have been, the change counts as
/// tried.
fn nothing_done(kind: ErrorKind) -> bool {
    use ErrorKind as K;
    matches!(
        kind,
        K::Auth
            | K::Certificate
            | K::TlsRequired
            | K::RateLimited
            | K::Quota
            | K::NotFound
            | K::Permission
            | K::Unsupported
            | K::StateExpired
            | K::Invalid
            | K::Conflict
            | K::Locked
    )
}

/// The difference between two states, taken apart, so that earlier plans can keep their share.
struct Wanted {
    add_flags: Flags,
    del_flags: Flags,
    add: BTreeSet<i64>,
    remove: BTreeSet<i64>,
    step: Option<(i64, i64)>,
}

impl Wanted {
    fn new(route: &[Intent]) -> Self {
        let (mut add_flags, mut del_flags) = (Flags::empty(), Flags::empty());
        let (mut plus, mut minus, mut step) = (BTreeSet::new(), BTreeSet::new(), None);
        for i in route {
            match i {
                Intent::Flags { add, remove } => (add_flags, del_flags) = (*add, *remove),
                Intent::Labels { add, remove } => {
                    plus.extend(add);
                    minus.extend(remove);
                }
                Intent::Move { from, to } => step = Some((*from, *to)),
                _ => {}
            }
        }
        Self {
            add_flags,
            del_flags,
            add: plus,
            remove: minus,
            step,
        }
    }

    /// The part of `plan` that is still wanted. It is not wanted a second time.
    fn take(&mut self, plan: &Intent, multi: bool) -> Option<Intent> {
        match plan {
            Intent::Flags { add, remove } => {
                let (add, remove) = (*add & self.add_flags, *remove & self.del_flags);
                self.add_flags -= add;
                self.del_flags -= remove;
                (!(add | remove).is_empty()).then_some(Intent::Flags { add, remove })
            }
            Intent::Labels { add, remove } => {
                let add: Vec<i64> = add.iter().copied().filter(|m| self.add.remove(m)).collect();
                let remove: Vec<i64> = remove
                    .iter()
                    .copied()
                    .filter(|m| self.remove.remove(m))
                    .collect();
                (!add.is_empty() || !remove.is_empty()).then_some(Intent::Labels { add, remove })
            }
            Intent::Move { from, to } => {
                // On folder servers a move starts wherever the message is.
                let same = self
                    .step
                    .is_some_and(|(f, t)| t == *to && (f == *from || !multi));
                self.step.take_if(|_| same).map(|_| plan.clone())
            }
            _ => None,
        }
    }

    fn rest(self, multi: bool) -> Vec<Intent> {
        let mut out = Vec::new();
        if !(self.add_flags | self.del_flags).is_empty() {
            out.push(Intent::Flags {
                add: self.add_flags,
                remove: self.del_flags,
            });
        }
        let labels = (!self.add.is_empty() || !self.remove.is_empty()).then(|| Intent::Labels {
            add: self.add.into_iter().collect(),
            remove: self.remove.into_iter().collect(),
        });
        let step = self.step.map(|(from, to)| Intent::Move { from, to });
        // The same order as in `route`.
        if multi {
            out.extend(step.into_iter().chain(labels))
        } else {
            out.extend(labels.into_iter().chain(step))
        }
        out
    }
}

/// What is known about a mailbox from sync, in ticks. See `mailbox.passed` and `mailbox.seen`.
struct Standing {
    passed: i64,
    seen: i64,
    /// It is part of a scope, so there will be another sync.
    covered: bool,
    /// Nothing older is left to fetch, so that a sync notices every removal.
    complete: bool,
}

impl Work<'_> {
    /// What is queued for a message, oldest first.
    pub fn queued(&self, message: i64) -> Res<Vec<Queued>> {
        let mut s = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM op o WHERE o.message_id = ?1 ORDER BY o.id"
        ))?;
        let mut rows = s.query([message])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(read_op(r)?);
        }
        Ok(out)
    }

    /// The same, as far as [`fold`] needs it.
    pub fn ops(&self, message: i64) -> Res<Vec<Op>> {
        Ok(self.queued(message)?.iter().map(Queued::op).collect())
    }

    pub fn drop_op(&mut self, id: i64) -> Res<()> {
        self.conn
            .prepare_cached("DELETE FROM op WHERE id = ?1")?
            .execute([id])?;
        Ok(())
    }

    pub fn add_op(
        &mut self,
        account: i64,
        message: i64,
        intent: &Intent,
        action: Option<i64>,
    ) -> Res<i64> {
        self.conn
            .prepare_cached(
                "INSERT INTO op(account_id, message_id, action_id, kind) VALUES(?1, ?2, ?3, ?4)",
            )?
            .execute(params![account, message, action, intent.number()])?;
        let id = self.conn.last_insert_rowid();
        self.change_op(id, intent)?;
        Ok(id)
    }

    /// Write the arguments of an operation.
    pub fn change_op(&mut self, id: i64, intent: &Intent) -> Res<()> {
        let set = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> Res<()> {
            self.conn.prepare_cached(sql)?.execute(p)?;
            Ok(())
        };
        match intent {
            Intent::Flags { add, remove } => set(
                "UPDATE op SET add_flags = ?2, del_flags = ?3 WHERE id = ?1",
                &[&id, &add.bits(), &remove.bits()],
            ),
            Intent::Labels { add, remove } => set(
                "UPDATE op SET add_boxes = ?2, del_boxes = ?3 WHERE id = ?1",
                &[
                    &id,
                    &serde_json::to_string(add)?,
                    &serde_json::to_string(remove)?,
                ],
            ),
            Intent::Move { from, to } => set(
                "UPDATE op SET from_box = ?2, to_box = ?3 WHERE id = ?1",
                &[&id, from, to],
            ),
            Intent::Delete { from } => {
                set("UPDATE op SET from_box = ?2 WHERE id = ?1", &[&id, from])
            }
            Intent::Append { to } | Intent::Create { mailbox: to } => {
                set("UPDATE op SET to_box = ?2 WHERE id = ?1", &[&id, to])
            }
            Intent::Replaced => Ok(()),
        }
    }

    /// Queue what it takes for the user to see `to`. What was planned before and not sent yet is
    /// changed accordingly; it keeps its place in the queue as far as it still leads there.
    pub fn aim(&mut self, row: &Row, to: &State, action: Option<i64>) -> Res<()> {
        self.stale(row.id);
        let boxes = self.boxes()?;
        if boxes.is_drop_box(row.account) {
            // The server knows nothing but the message itself.
            self.put_flags(row.id, row.known, to.flags)?;
            return if row.has(traits::OUTBOX) {
                Ok(())
            } else {
                self.set_places(row, &to.at)
            };
        }

        let queued = self.queued(row.id)?;
        let upload = queued
            .iter()
            .find(|q| matches!(q.intent, Intent::Append { .. }));
        // The server cannot store these, or it will learn them together with the message.
        let unsent = row.has(traits::OUTBOX) || upload.is_some_and(|q| !q.committed());
        let ours = if unsent { Flags::all() } else { !row.known };
        let truth = State {
            flags: (row.remote_flags - ours) | (to.flags & ours),
            at: row.truth().at,
        };
        if truth.flags != row.remote_flags {
            self.put_flags(row.id, row.known, truth.flags)?;
        }

        let multi = boxes.is_multi(row.account);
        let (visible, plans, new, all) = boxes.with_shape(row.account, |shape| {
            let fixed: Vec<Op> = queued
                .iter()
                .filter(|q| !q.is_plan())
                .map(Queued::op)
                .collect();
            let (base, _) = fold(&truth, row.exists(), &fixed, shape);
            // Where an invisible message will be is not known, so only its flags can be changed.
            let visible = !base.at.is_empty();
            let mut to = if visible {
                to.clone()
            } else {
                State {
                    flags: to.flags,
                    at: BTreeSet::new(),
                }
            };
            shape.complete(&mut to.at);
            let plans: Vec<&Queued> = queued
                .iter()
                .filter(|q| q.is_plan() && (visible || matches!(q.intent, Intent::Flags { .. })))
                .collect();
            let all = route(&base, &to, shape);

            let mut wanted = Wanted::new(&all);
            let kept: Vec<(&Queued, Option<Intent>)> = plans
                .iter()
                .map(|q| (*q, wanted.take(&q.intent, multi)))
                .collect();
            let new = wanted.rest(multi);
            let mut result = fixed;
            result.extend(kept.iter().filter_map(|(q, i)| {
                Some(Op {
                    intent: i.clone()?,
                    ..q.op()
                })
            }));
            result.sort_unstable_by_key(|o| o.id);
            result.extend(new.iter().map(|i| Op {
                id: i64::MAX,
                intent: i.clone(),
                busy: false,
                sent: None,
            }));
            let leads_there = !visible || fold(&truth, row.exists(), &result, shape).0 == to;
            let plans: Vec<(i64, Intent, Option<Intent>)> = kept
                .into_iter()
                .map(|(q, i)| (q.id, q.intent.clone(), i.filter(|_| leads_there)))
                .collect();
            (
                visible,
                plans,
                if leads_there { new } else { all.clone() },
                all,
            )
        });
        debug_assert!(visible || !all.iter().any(|i| !matches!(i, Intent::Flags { .. })));
        for (id, old, kept) in plans {
            match kept {
                None => self.drop_op(id)?,
                Some(i) if i != old => self.change_op(id, &i)?,
                Some(_) => {}
            }
        }
        for i in new {
            self.add_op(row.account, row.id, &i, action)?;
        }
        Ok(())
    }

    /// Delete a message permanently, here and on the server.
    pub fn delete_for_good(&mut self, row: &Row, action: Option<i64>) -> Res<()> {
        let boxes = self.boxes()?;
        let queued = self.queued(row.id)?;
        let uploaded = queued
            .iter()
            .any(|q| matches!(q.intent, Intent::Append { .. }) && q.committed());
        let only_here = row.has(traits::LOCAL) && !uploaded
            || boxes.is_drop_box(row.account) && row.remote_id.is_none()
            || row.has(traits::OUTBOX);
        if only_here {
            return self.purge(row.id);
        }
        let mut fixed = Vec::new();
        for q in &queued {
            if q.is_plan() || q.intent == Intent::Replaced {
                self.drop_op(q.id)?;
            } else {
                fixed.push(q.op());
            }
        }
        let (base, _) =
            boxes.with_shape(row.account, |s| fold(&row.truth(), row.exists(), &fixed, s));
        let from = base
            .at
            .iter()
            .copied()
            .max_by_key(|m| (boxes.is_bin(*m), boxes.is_folder(*m)));
        if let Some(from) = from {
            self.add_op(row.account, row.id, &Intent::Delete { from }, action)?;
        }
        self.stale(row.id);
        Ok(())
    }

    /// Queue for one row what was queued for another one that turned out to be the same message.
    pub fn adopt_ops(&mut self, old: i64, new: i64) -> Res<()> {
        // What the user did to the newer row counts, even if it has been carried out since and is
        // not in the queue any more.
        let done = self
            .conn
            .prepare_cached(
                "SELECT action_id, add_flags | del_flags, entered <> '[]' OR \"left\" <> '[]' FROM action_message
                 WHERE message_id = ?1",
            )?
            .query_map([new], |r| Ok((r.get(0)?, flags(r.get(1)?), r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<(i64, Flags, bool)>>>()?;
        for q in self.queued(old)?.iter().filter(|q| q.busy.is_none()) {
            let later = || {
                done.iter()
                    .filter(|(a, ..)| q.action.is_some_and(|mine| *a > mine))
            };
            match &q.intent {
                Intent::Flags { add, remove } => {
                    let touched = later().fold(Flags::empty(), |f, (_, t, _)| f | *t);
                    let rest = Intent::Flags {
                        add: *add - touched,
                        remove: *remove - touched,
                    };
                    if (*add | *remove).difference(touched).is_empty() {
                        self.drop_op(q.id)?;
                    } else if rest != q.intent {
                        self.change_op(q.id, &rest)?;
                    }
                }
                Intent::Labels { .. } | Intent::Move { .. }
                    if later().any(|(_, _, moved)| *moved) =>
                {
                    self.drop_op(q.id)?;
                }
                _ => {}
            }
        }
        self.conn
            .prepare_cached("UPDATE op SET message_id = ?1 WHERE message_id = ?2")?
            .execute([old, new])?;
        self.stale(old);
        Ok(())
    }

    /// The server is already where this operation leads.
    pub fn superseded(&mut self, op: i64) -> Res<()> {
        // For an upload this means that sync has found the message before we learned that the
        // upload had worked. The version it replaces may still be there.
        let replaces: Option<i64> = self
            .conn
            .prepare_cached("SELECT replaces FROM op WHERE id = ?1")?
            .query_row([op], |r| r.get(0))
            .optional()?
            .flatten();
        self.drop_op(op)?;
        match replaces {
            Some(old) => self.discard_replaced(old),
            None => Ok(()),
        }
    }

    /// The successor of this message is on the server, but this one was not deleted with it.
    fn discard_replaced(&mut self, old: i64) -> Res<()> {
        match self.row(old)? {
            Some(row) => self.delete_for_good(&row, None),
            None => Ok(()),
        }
    }

    /// This message was changed elsewhere, so it is not the version that was to be replaced. It
    /// stays next to its successor, and the user decides.
    pub fn keep_replaced(&mut self, id: i64) -> Res<()> {
        self.conn
            .prepare_cached("DELETE FROM op WHERE message_id = ?1 AND kind = 6")?
            .execute([id])?;
        self.conn
            .prepare_cached("UPDATE op SET replaces = NULL WHERE replaces = ?1")?
            .execute([id])?;
        self.stale(id);
        Ok(())
    }

    fn standing(&self, mailbox: i64) -> Res<Standing> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT passed, seen, (SELECT max(complete) FROM sync_scope s, json_each(s.mailboxes) j
                   WHERE s.account_id = m.account_id AND j.value = m.id)
                 FROM mailbox m WHERE id = ?1",
            )?
            .query_row([mailbox], |r| {
                let complete: Option<bool> = r.get(2)?;
                let (covered, complete) = (complete.is_some(), complete.unwrap_or(false));
                Ok(Standing { passed: r.get(0)?, seen: r.get(1)?, covered, complete })
            })
            .optional()?
            .unwrap_or(Standing { passed: 0, seen: 0, covered: false, complete: false }))
    }

    /// Whether sync has confirmed since `since` that the message is where we think it is. If nothing
    /// will ever tell, we have to assume it.
    fn is_confirmed(&mut self, row: &Row, since: i64, sync_first: &mut BTreeSet<i64>) -> Res<bool> {
        let mut any = false;
        for m in self.speakers(row)? {
            let s = self.standing(m)?;
            if !s.covered {
                continue;
            }
            any = true;
            if s.seen > since {
                return Ok(true);
            }
            // Otherwise it has to wait until older mail is here.
            if s.passed <= since || s.complete {
                sync_first.insert(m);
            }
        }
        Ok(!any)
    }

    /// Operations that are first in the queue of their message, without those in a JSON list.
    fn candidates(&self, account: i64, after: i64, resting: &str) -> Res<Vec<Queued>> {
        let mut s = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM op o WHERE o.account_id = ?1 AND o.id > ?3 AND {IN_TURN} ORDER BY o.id LIMIT {PAGE}"
        ))?;
        let mut rows = s.query(params![account, resting, after])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(read_op(r)?);
        }
        Ok(out)
    }

    /// Look at some more of those that are queued, and hand out the first that is possible together with
    /// what can be done in the same go.
    pub(crate) fn next_operation(
        &mut self,
        account: i64,
        resting: &str,
        mut search: Search,
    ) -> Res<Looked> {
        // There is only one at a time, so this one was never answered. Sync may have found out since
        // that it has worked.
        let unanswered = self
            .conn
            .prepare_cached(
                "UPDATE op INDEXED BY op_busy SET busy = NULL WHERE busy IS NOT NULL AND account_id = ?1
                 RETURNING message_id",
            )?
            .query_map([account], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        if !unanswered.is_empty() {
            unanswered
                .into_iter()
                .filter(|m| *m != 0)
                .for_each(|m| self.stale(m));
            self.flush()?;
        }
        let mut open: Option<Operation> = None;
        let (mut room, mut patience) = (MAX_REFS, MAX_SCAN);
        'scan: loop {
            let page = self.candidates(account, search.after, resting)?;
            let Some(last) = page.last() else {
                if open.is_none() && search.dropped {
                    return Ok(Looked::On(Search::default()));
                }
                break;
            };
            search.after = last.id;
            for q in page {
                if open.is_some() {
                    patience -= 1;
                }
                if patience == 0 {
                    break 'scan;
                }
                let (kind, item) = match self.prepare(&q, &mut search.sync_first)? {
                    Prepared::Ready(kind, item) => (kind, item),
                    Prepared::Later => continue,
                    Prepared::Dropped => {
                        search.dropped = true;
                        continue;
                    }
                };
                room = room.min(q.limit());
                match &mut open {
                    None => {
                        let (attempt, retry) = (self.tick(), item.sent.is_some());
                        open = Some(Operation {
                            account,
                            attempt,
                            retry,
                            kind,
                            items: vec![item],
                        });
                    }
                    // Messages whose attempts failed together are tried in smaller groups.
                    Some(o)
                        if o.items.len() < room
                            && o.retry == item.sent.is_some()
                            && o.kind.joins(&kind) =>
                    {
                        o.items.push(item);
                    }
                    Some(_) => continue,
                }
                self.conn
                    .prepare_cached(
                        "UPDATE op SET busy = ?2, sent = ifnull(sent, ?2) WHERE id = ?1",
                    )?
                    .execute([q.id, self.tick()])?;
                let single = open.as_ref().is_some_and(|o| !o.kind.joins(&o.kind));
                if single || open.as_ref().is_some_and(|o| o.items.len() >= room) {
                    break 'scan;
                }
            }
            if open.is_none() {
                return Ok(Looked::On(search));
            }
        }
        let mut out = NextOperation {
            operation: open,
            sync_first: Vec::new(),
        };
        if out.operation.is_none() {
            for m in search.sync_first {
                out.sync_first.push(MailboxId(self.known_by(m)?));
            }
        }
        Ok(Looked::Done(out))
    }

    /// The engine finds a scope by the mailboxes it is to feed. The folder of Google's labels is not
    /// among them if it is not kept itself, but they are.
    fn known_by(&mut self, mailbox: i64) -> Res<i64> {
        let boxes = self.boxes()?;
        if boxes.get(mailbox).is_none_or(|b| b.synced) {
            return Ok(mailbox);
        }
        let other: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT o.value FROM mailbox m JOIN sync_scope s ON s.account_id = m.account_id, json_each(s.mailboxes) o
                 WHERE m.id = ?1 AND o.value <> ?1 AND EXISTS (SELECT 1 FROM json_each(s.mailboxes) WHERE value = ?1)
                 LIMIT 1",
            )?
            .query_row([mailbox], |r| r.get(0))
            .optional()?;
        Ok(other.unwrap_or(mailbox))
    }

    /// Find out what has to be sent for an operation.
    fn prepare(&mut self, q: &Queued, sync_first: &mut BTreeSet<i64>) -> Res<Prepared> {
        let boxes = self.boxes()?;
        let place = |id: i64| {
            boxes.get(id).map(|b| Place {
                id,
                remote_id: b.remote_id.clone(),
            })
        };
        let places = |ids: &[i64]| ids.iter().filter_map(|id| place(*id)).collect::<Vec<_>>();
        let planned = |id: &i64| boxes.get(*id).is_some_and(|b| b.home == Home::Planned);
        if let Intent::Create { mailbox } = q.intent {
            return self.prepare_creation(q, mailbox);
        }
        let Some(row) = self.row(q.message)? else {
            self.drop_op(q.id)?;
            return Ok(Prepared::Dropped);
        };
        let waits = match &q.intent {
            Intent::Labels { add, .. } => add.iter().any(planned),
            Intent::Move { to, .. } | Intent::Append { to } => planned(to),
            _ => false,
        };
        if waits {
            return Ok(Prepared::Later);
        }
        if let Intent::Append { to } = q.intent {
            return self.prepare_upload(q, &row, to, sync_first);
        }

        let Some(at) = row.address(&boxes) else {
            if let Some((since, mailbox)) = row.waiting {
                let s = self.standing(mailbox)?;
                // It can be that we learn only after a look at that mailbox that the message should have been
                // in it. Then the next look finds it or gives it up.
                if !s.covered || s.passed <= since || s.complete {
                    sync_first.insert(mailbox);
                }
            }
            return Ok(Prepared::Later);
        };
        if let Some(since) = q.held_since()
            && !self.is_confirmed(&row, since, sync_first)?
        {
            return Ok(Prepared::Later);
        }
        let kind = match &q.intent {
            Intent::Flags { add, remove } => {
                // The server may have changed its mind about what it can store.
                let ours = !row.known;
                if !((*add | *remove) & ours).is_empty() {
                    self.put_flags(
                        row.id,
                        row.known,
                        (row.remote_flags | (*add & ours)) - (*remove & ours),
                    )?;
                }
                let (add, remove) = (*add & row.known, *remove & row.known);
                (!(add | remove).is_empty()).then_some(Kind::Flags { add, remove })
            }
            Intent::Labels { add, remove } => {
                let (add, remove) = (places(add), places(remove));
                (!add.is_empty() || !remove.is_empty()).then_some(Kind::Labels { add, remove })
            }
            Intent::Move { from, to } => {
                // Somebody may have moved it since, but it is the message that the user wants there.
                let folder = row
                    .truth()
                    .at
                    .into_iter()
                    .find(|m| boxes.is_folder(*m))
                    .unwrap_or(*from);
                let stays = boxes.with_shape(row.account, |s| s.rest == Some(folder))
                    && !boxes.is_folder(*to);
                if folder == *to {
                    // A sync has said so while nobody knew yet what had become of the last attempt.
                    None
                } else if stays {
                    // It has left the trash already, and needs nothing but the label.
                    place(*to).map(|to| Kind::Labels {
                        add: vec![to],
                        remove: Vec::new(),
                    })
                } else {
                    place(folder)
                        .zip(place(*to))
                        .map(|(from, to)| Kind::Move { from, to })
                }
            }
            Intent::Delete { .. } => {
                let truth = row.truth();
                let drafts = boxes
                    .account(row.account)
                    .and_then(|a| a.role(MailboxRole::Drafts))
                    .filter(|d| truth.flags.contains(Flags::DRAFT) && truth.at.contains(d));
                match drafts.and_then(place) {
                    Some(mailbox) => Some(Kind::DeleteDraft { mailbox }),
                    None => Some(Kind::Delete),
                }
            }
            Intent::Append { .. } | Intent::Replaced | Intent::Create { .. } => None,
        };
        let Some(kind) = kind else {
            self.drop_op(q.id)?;
            self.stale(row.id);
            return Ok(Prepared::Dropped);
        };
        Ok(Prepared::Ready(
            kind,
            Item {
                op: q.id,
                message: row.id,
                at: Some(at),
                revision: row.revision,
                sent: q.sent,
            },
        ))
    }

    fn prepare_creation(&mut self, q: &Queued, mailbox: i64) -> Res<Prepared> {
        let boxes = self.boxes()?;
        let Some(b) = boxes.get(mailbox).filter(|b| b.home == Home::Planned) else {
            self.drop_op(q.id)?;
            return Ok(Prepared::Dropped);
        };
        let (path, parent): (String, Option<i64>) = self
            .conn
            .prepare_cached("SELECT path, parent_id FROM mailbox WHERE id = ?1")?
            .query_row([mailbox], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let name = serde_json::from_str::<Vec<String>>(&path)?
            .pop()
            .unwrap_or_default();
        let parent = parent
            .and_then(|p| boxes.get(p))
            .map(|p| p.remote_id.clone());
        let kind = Kind::Create {
            mailbox,
            name,
            parent,
            kind: b.kind,
        };
        Ok(Prepared::Ready(
            kind,
            Item {
                op: q.id,
                message: 0,
                at: None,
                revision: None,
                sent: q.sent,
            },
        ))
    }

    fn prepare_upload(
        &mut self,
        q: &Queued,
        row: &Row,
        to: i64,
        sync_first: &mut BTreeSet<i64>,
    ) -> Res<Prepared> {
        let boxes = self.boxes()?;
        if let Some(since) = q.held_since() {
            let s = self.standing(to)?;
            if s.covered && s.passed <= since {
                sync_first.insert(to);
                return Ok(Prepared::Later);
            }
        }
        let mut replace = None;
        if let Some(old) = q.replaces.map(|old| self.row(old)).transpose()?.flatten() {
            let in_doubt = self
                .queued(old.id)?
                .iter()
                .any(|q| matches!(q.intent, Intent::Append { .. }));
            match (old.address(&boxes), old.waiting) {
                // From where the server would not expect it, such as the inbox after Drafts was deleted, it is taken in a
                // step of its own.
                (Some(_), _) if !old.truth().at.contains(&to) => {}
                (Some(at), _) => replace = Some((at, old.revision)),
                (None, Some((since, mailbox))) => {
                    let s = self.standing(mailbox)?;
                    if s.covered && s.passed <= since {
                        sync_first.insert(mailbox);
                    }
                    return Ok(Prepared::Later);
                }
                // The older version may be on the server without our knowing. If this one went first,
                // there would be two in the end.
                (None, None) if in_doubt => return Ok(Prepared::Later),
                // Somebody has deleted it.
                (None, None) => {}
            }
        }
        let file: Option<(String, i64)> = self
            .conn
            .prepare_cached(
                "SELECT f.name, f.size FROM file_ref r JOIN file f ON f.id = r.file_id
                 WHERE r.owner = ?1 AND r.owner_id = ?2 AND r.part = ?3",
            )?
            .query_row(params![Owner::Message as i64, row.id, RAW], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let message_id = self.detail(row.id)?.and_then(|d| d.headers.message_id);
        let to = boxes.get(to).map(|b| Place {
            id: to,
            remote_id: b.remote_id.clone(),
        });
        let (Some((name, size)), Some(message_id), Some(to)) = (file, message_id, to) else {
            // Cannot be sent, but it is the only copy of the message.
            tracing::warn!("a message that was to be uploaded is incomplete");
            self.conn
                .prepare_cached("UPDATE op SET parked = 1 WHERE id = ?1")?
                .execute([q.id])?;
            return Ok(Prepared::Later);
        };
        let kind = Kind::Append(Box::new(Upload {
            to,
            file: self.cx.files.stored(name, u64::try_from(size).unwrap_or(0)),
            flags: row.remote_flags,
            date: row.date,
            message_id,
            replace,
        }));
        Ok(Prepared::Ready(
            kind,
            Item {
                op: q.id,
                message: row.id,
                at: None,
                revision: None,
                sent: q.sent,
            },
        ))
    }

    /// `None` if the operation is not under way any more: its message was deleted meanwhile, or it
    /// was handed out again.
    fn under_way(&self, op: &Operation, item: &Item) -> Res<Option<Queued>> {
        let mut s = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM op o WHERE o.id = ?1 AND o.busy = ?2"
        ))?;
        let mut rows = s.query([item.op, op.attempt])?;
        rows.next()?.map(read_op).transpose()
    }

    fn complete(&mut self, op: &Operation, outcome: &OpOutcome, report: &mut Report) -> Res<()> {
        let failed: HashMap<&RemoteRef, &Error> =
            outcome.failed.iter().map(|(r, e)| (r, e)).collect();
        let missing: HashSet<&RemoteRef> = outcome.missing.iter().collect();
        let moved: HashMap<&RemoteRef, Option<&RemoteRef>> = outcome
            .moved
            .iter()
            .map(|(old, new)| (old, new.as_ref()))
            .collect();
        for item in &op.items {
            let Some(q) = self.under_way(op, item)? else {
                continue;
            };
            if let Some(e) = item.at.as_ref().and_then(|at| failed.get(at)) {
                self.failed(op, item, &q, e, 1, report)?;
                continue;
            }
            if let Kind::Create { mailbox, .. } = &op.kind {
                match &outcome.mailbox {
                    Some(m) => {
                        self.drop_op(q.id)?;
                        self.mailbox_created(*mailbox, m.clone())?;
                    }
                    None => {
                        let e = Error::protocol("The server did not say what it has created");
                        self.failed(op, item, &q, &e, 1, report)?;
                    }
                }
                continue;
            }
            let Some(row) = self.row(item.message)? else {
                continue;
            };
            self.stale(row.id);
            let gone = item.at.as_ref().is_some_and(|at| missing.contains(at));
            // If we have tried to move it before, that has worked, or somebody else was faster.
            if gone
                && !matches!(
                    (&op.kind, item.sent),
                    (Kind::Delete | Kind::DeleteDraft { .. }, _) | (Kind::Move { .. }, Some(_))
                )
            {
                let e = Error::not_found("The server does not have this message any more");
                self.failed(op, item, &q, &e, 1, report)?;
                continue;
            }
            if matches!(op.kind, Kind::Delete | Kind::DeleteDraft { .. }) {
                if gone && item.sent.is_none() {
                    // Somebody else has deleted or moved it. If it turns up again, where it is then
                    // decides whether it still has to be deleted.
                    self.conn
                        .prepare_cached("UPDATE op SET busy = NULL, sent = NULL WHERE id = ?1")?
                        .execute([q.id])?;
                    self.lose_address(row.id)?;
                } else {
                    self.purge(row.id)?;
                }
                continue;
            }
            if gone {
                self.conn
                    .prepare_cached("UPDATE op SET busy = NULL WHERE id = ?1")?
                    .execute([q.id])?;
                self.lose_address(row.id)?;
                continue;
            }
            self.drop_op(q.id)?;
            let sent = q.sent.unwrap_or(op.attempt);
            match &op.kind {
                Kind::Flags { add, remove } => {
                    self.put_flags(row.id, row.known, (row.remote_flags | *add) - *remove)?;
                    self.confirm(row.id)?;
                }
                Kind::Labels { add, remove } => {
                    let mut at = row.truth().at;
                    at.retain(|m| remove.iter().all(|r| r.id != *m));
                    at.extend(add.iter().map(|a| a.id));
                    self.set_places(&row, &at)?;
                    self.confirm(row.id)?;
                }
                Kind::Move { from, to } => {
                    let new = match item.at.as_ref().and_then(|at| moved.get(at)) {
                        Some(new) => *new,
                        // Ids survive a move unless the server says otherwise, numbers never do.
                        None => item.at.as_ref().filter(|at| matches!(at, RemoteRef::Id(_))),
                    };
                    let boxes = self.boxes()?;
                    let at = boxes.with_shape(row.account, |s| {
                        relocate(&row.truth().at, from.id, to.id, s)
                    });
                    self.arrive(&row, at, to.id, new, sent)?;
                }
                Kind::Append(u) => {
                    // Who asks again is told where something with this Message-ID is. With a draft that can be what
                    // another program has made of it since, and the next version would replace that. A sync tells.
                    let is_sure = !op.retry() || !row.flags.contains(Flags::DRAFT);
                    let new = outcome.created.as_ref().filter(|_| is_sure);
                    self.arrive(&row, BTreeSet::from([u.to.id]), u.to.id, new, sent)?;
                    if let Some(old) = q.replaces {
                        // One that is not there may have another number by now.
                        let there = u
                            .replace
                            .as_ref()
                            .is_some_and(|(at, _)| !missing.contains(at));
                        match u.replace.as_ref().map(|(at, _)| failed.get(at)) {
                            // Deleted together with the upload.
                            Some(None) if there => self.purge(old)?,
                            Some(Some(e)) if e.kind == ErrorKind::Conflict => {
                                self.found_other_version(row.id)?;
                                self.keep_replaced(old)?;
                            }
                            _ => self.discard_replaced(old)?,
                        }
                    }
                }
                Kind::Delete | Kind::DeleteDraft { .. } | Kind::Create { .. } => {}
            }
        }
        Ok(())
    }

    /// The server has put a message into `to`, at `new` if it told us, and it may have been there
    /// since `sent`.
    fn arrive(
        &mut self,
        row: &Row,
        mut at: BTreeSet<i64>,
        to: i64,
        new: Option<&RemoteRef>,
        sent: i64,
    ) -> Res<()> {
        let spot = match new {
            Some(RemoteRef::Id(id)) => Some(Spot {
                remote_id: Some(id.clone()),
                boxes: at.clone(),
                ..Spot::default()
            }),
            Some(RemoteRef::Uid {
                mailbox,
                uidvalidity,
                uid,
            }) => {
                let boxes = self.boxes()?;
                let place = boxes
                    .account(row.account)
                    .and_then(|a| a.remote(mailbox))
                    .and_then(|m| boxes.get(m));
                if let Some(b) = place.filter(|b| b.uidvalidity.is_none()) {
                    self.check_validity(b.id, *uidvalidity)?;
                }
                // If we know the mailbox under another numbering, the next sync sorts it out.
                place
                    .filter(|b| b.uidvalidity.is_none_or(|v| v == *uidvalidity))
                    .map(|b| {
                        at.insert(b.id);
                        Spot {
                            uid: Some((b.id, *uid)),
                            boxes: at.clone(),
                            ..Spot::default()
                        }
                    })
            }
            None => None,
        };
        let Some(spot) = spot else {
            return match self.successor(row, sent, Some(&BTreeSet::from([to])))? {
                Some(other) => self.take_over(row.id, other),
                None => self.wait_in(row, &at, to, sent, sent),
            };
        };
        let holder = match (&spot.remote_id, spot.uid) {
            (Some(id), _) => self.by_remote_id(row.account, id)?,
            (None, Some((mailbox, uid))) => self.by_uid(mailbox, uid)?,
            (None, None) => None,
        };
        match holder.filter(|h| *h != row.id) {
            // An earlier attempt had worked, and sync has stored the message as a new one.
            Some(other) => self.take_over(row.id, other),
            None => self.settle(row, &spot),
        }
    }

    /// One message of an operation was not changed, or we do not know whether it was. `group`:
    /// messages that failed together.
    fn failed(
        &mut self,
        op: &Operation,
        item: &Item,
        q: &Queued,
        error: &Error,
        group: usize,
        report: &mut Report,
    ) -> Res<()> {
        use ErrorKind as K;
        if error.kind == K::Conflict && group == 1 && matches!(op.kind, Kind::DeleteDraft { .. }) {
            // Another program has sent it, filed it, or written in it. That is not what was to be deleted, and what
            // it is now the next sync tells.
            self.drop_op(q.id)?;
            self.stale(item.message);
            return Ok(());
        }
        let sure = nothing_done(error.kind);
        let sent = if sure { item.sent } else { q.sent };
        // If it was held back, a sync has told since that no attempt before this one had worked.
        let (mut failures, mut hold, mut max_refs) =
            (q.failures, q.hold.filter(|_| sure), q.max_refs);
        // Otherwise a refusal only says that it is not done once more. What became of the attempts
        // before is for a sync to tell, and as long as nobody knows, what the user has done since must
        // not be compared with the old state.
        let in_doubt = item.sent.is_some()
            && q.hold.is_none()
            && q.failures < 2 * MAX_FAILURES
            && item.message != 0
            && !matches!(op.kind, Kind::Append(_));
        let mut rest = false;
        let again = match error.kind {
            // The change itself is fine.
            K::Network
            | K::Timeout
            | K::RateLimited
            | K::Auth
            | K::Certificate
            | K::TlsRequired
            | K::Uncertain
            | K::Locked
            | K::Cancelled
            | K::Storage => {
                rest = true;
                true
            }
            // The message is not where we think. Sync will tell, and until then trying again is
            // useless.
            K::StateExpired | K::NotFound if item.message != 0 => {
                hold = Some(self.tick());
                failures += 1;
                failures < MAX_FAILURES
            }
            // Confusion about a response usually ends with the connection it happened on.
            K::StateExpired | K::NotFound | K::Protocol | K::Internal => {
                rest = true;
                failures += 1;
                failures < MAX_FAILURES
            }
            // One of them may be the culprit. Smaller groups will tell which.
            K::Invalid | K::Conflict | K::Crypto => false,
            // These are about the operation, not about a message.
            K::Quota | K::Permission | K::Unsupported if in_doubt => {
                hold = Some(self.tick());
                failures += 1;
                true
            }
            K::Quota | K::Permission | K::Unsupported => {
                return self.give_up(q, sent, error, report);
            }
        };
        if !again {
            if group > 1 {
                max_refs = i64::try_from(group.div_ceil(2)).ok();
            } else if in_doubt {
                hold = Some(self.tick());
                failures += 1;
            } else {
                return self.give_up(q, sent, error, report);
            }
        }
        if rest {
            report.rest = report.rest.max(Some(error.retry_after.unwrap_or_default()));
        }
        self.conn
            .prepare_cached(
                "UPDATE op SET busy = NULL, sent = ?2, hold = ?3, failures = ?4, max_refs = ?5 WHERE id = ?1",
            )?
            .execute(params![q.id, sent, hold, failures, max_refs])?;
        if item.message != 0 {
            self.stale(item.message);
        }
        Ok(())
    }

    /// Everything that a sync of one of these mailboxes reads, and they themselves.
    fn read_together(&self, account: i64, mailboxes: &[MailboxId]) -> Res<BTreeSet<i64>> {
        let mut all: BTreeSet<i64> = mailboxes.iter().map(|m| m.0).collect();
        let mut s = self
            .conn
            .prepare_cached("SELECT mailboxes FROM sync_scope WHERE account_id = ?1")?;
        let mut rows = s.query([account])?;
        while let Some(r) = rows.next()? {
            let scope: BTreeSet<i64> =
                serde_json::from_str(r.get_ref(0)?.as_str().map_err(|_| damaged())?)?;
            if mailboxes.iter().any(|m| scope.contains(&m.0)) {
                all.extend(scope);
            }
        }
        Ok(all)
    }

    /// See [`Store::give_up_waiting`].
    fn give_up_waiting(
        &mut self,
        account: i64,
        silent: &BTreeSet<i64>,
        older: bool,
        error: &Error,
        report: &mut Report,
    ) -> Res<()> {
        let mut after = 0;
        loop {
            let page = self.candidates(account, after, "[]")?;
            let Some(last) = page.last() else {
                return Ok(());
            };
            after = last.id;
            for message in page.into_iter().map(|q| q.message).filter(|m| *m != 0) {
                // Read again, because an upload may replace another version since the one before it was
                // given up.
                let queue = self.queued(message)?;
                let Some(first) = queue.first() else { continue };
                if !self.waits_in_vain(first, silent, older)? {
                    continue;
                }
                if matches!(first.intent, Intent::Append { .. }) {
                    // It stays here, with all that the user has done to it.
                    self.give_up(first, first.sent, error, report)?;
                    continue;
                }
                for q in queue.iter().filter(|q| q.intent != Intent::Replaced) {
                    self.give_up(q, q.sent, error, report)?;
                }
            }
        }
    }

    /// Whether an operation waits for news that only these mailboxes could bring.
    fn waits_in_vain(&mut self, q: &Queued, silent: &BTreeSet<i64>, older: bool) -> Res<bool> {
        let Some(row) = self.row(q.message)? else {
            return Ok(false);
        };
        let boxes = self.boxes()?;
        let is_silent = |w: &Self, mailbox: i64, since: i64| -> Res<bool> {
            let s = w.standing(mailbox)?;
            // What only a backfill can tell is not known after a sync that has passed.
            Ok(silent.contains(&mailbox)
                && (!older || s.covered && s.passed > since && !s.complete))
        };
        if let Intent::Append { to } = q.intent {
            if let Some(since) = q.held_since()
                && self.standing(to)?.passed <= since
                && is_silent(self, to, since)?
            {
                return Ok(true);
            }
            let former = q.replaces.map(|old| self.row(old)).transpose()?.flatten();
            let former = former
                .filter(|f| f.address(&boxes).is_none())
                .and_then(|f| f.waiting);
            return former.map_or(Ok(false), |(since, mailbox)| {
                is_silent(self, mailbox, since)
            });
        }
        if row.address(&boxes).is_none() {
            return row.waiting.map_or(Ok(false), |(since, mailbox)| {
                is_silent(self, mailbox, since)
            });
        }
        let Some(since) = q.held_since() else {
            return Ok(false);
        };
        if self.is_confirmed(&row, since, &mut BTreeSet::new())? {
            return Ok(false);
        }
        for m in self.speakers(&row)? {
            if self.standing(m)?.covered && !is_silent(self, m, since)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The old state shows again. `sent`: since when it may have worked nevertheless.
    fn give_up(
        &mut self,
        q: &Queued,
        sent: Option<i64>,
        error: &Error,
        report: &mut Report,
    ) -> Res<()> {
        if let Intent::Create { mailbox } = q.intent {
            self.drop_op(q.id)?;
            for (action, message) in self.abandon_mailbox(mailbox)? {
                if let Some(row) = self.row(message)? {
                    report.refuse(action, row.thread, error);
                }
            }
            return Ok(());
        }
        let Some(row) = self.row(q.message)? else {
            return self.drop_op(q.id);
        };
        self.stale(row.id);
        if !matches!(q.intent, Intent::Append { .. }) {
            self.drop_op(q.id)?;
            report.refuse(q.action, row.thread, error);
            return Ok(());
        }
        let next = self
            .conn
            .prepare_cached("UPDATE op SET replaces = ?2 WHERE replaces = ?1")?
            .execute(params![row.id, q.replaces])?;
        if next > 0 {
            // There is a newer version already, which now replaces the one before.
            return self.purge(row.id);
        }
        // It is the only copy, so the user keeps seeing it.
        self.conn
            .prepare_cached("UPDATE op SET busy = NULL, sent = ?2, parked = 1 WHERE id = ?1")?
            .execute(params![q.id, sent])?;
        report.refuse(None, row.thread, error);
        Ok(())
    }

    pub fn answer(&mut self, report: Report) -> Res<Answer> {
        let mut refused = Vec::new();
        for (action, (threads, error)) in report.refused {
            let what: Option<String> = match action {
                Some(id) => self
                    .conn
                    .prepare_cached("SELECT what FROM action WHERE id = ?1")?
                    .query_row([id], |r| r.get(0))
                    .optional()?,
                None => None,
            };
            if action.is_some() && what.is_none() {
                // The user has taken it back meanwhile, so it is not missed.
                continue;
            }
            let action = what.map(|w| serde_json::from_str(&w)).transpose()?;
            let error = error.unwrap_or_else(|| Error::internal("refused"));
            refused.push(Refused {
                action,
                thread_ids: threads.into_iter().map(ThreadId).collect(),
                error,
            });
        }
        Ok(Answer {
            changes: self.take_changes()?,
            refused,
            rest: report.rest,
        })
    }
}

enum Prepared {
    Ready(Kind, Item),
    /// Something has to happen first.
    Later,
    /// There was nothing to do.
    Dropped,
}
