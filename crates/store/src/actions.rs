//! What the user does with mail, and taking it back.
//!
//! An action is turned into a new state for each message it concerns; [`Work::aim`] finds out what
//! the server has to be told. The log records what really changed, message by message, so undoing
//! restores exactly that, whatever has happened to the queue in the meantime.
//!
//! Which messages of a conversation are meant depends on where the user is looking. On servers with
//! folders each copy is a message of its own, and archiving a conversation in the inbox must not
//! touch what is filed elsewhere.

use crate::db::{Commit, Lane};
use crate::fault::{Fault, Res};
use crate::message::traits;
use crate::overlay::State;
use crate::people;
use crate::roles::{category_from, category_number};
use crate::rows::Row;
use crate::summary::{Member, members};
use crate::threads::Choice;
use crate::work::{AccountInfo, Boxes, Changes, Work, flags};
use crate::{Query, Store};
use pr_types::api::{Action, Target, View};
use pr_types::{
    AccountId, ActionId, Address, Category, Error, ErrorKind, Flags, MailboxId, MailboxRole,
    MessageHeaders, MessageId, Result, ThreadId, Timestamp,
};
use rusqlite::{OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Conversations or messages per transaction.
const CHUNK: usize = crate::portion(500);
const DAY: Timestamp = 24 * 3600;

/// What an action has done.
#[derive(Debug, Default)]
pub struct Acted {
    /// For [`Store::undo`]. `None` if nothing changed, or if it cannot be undone.
    pub undo: Option<ActionId>,
    /// Conversations that changed.
    pub count: u32,
    /// For the UI.
    pub changes: Changes,
    /// It has worked only for some of them, and this is what stopped it. The rest is as it was.
    pub error: Option<Error>,
}

/// New mail that nobody has dealt with yet.
#[derive(Debug, Clone)]
pub struct Arrival {
    /// The message.
    pub message_id: MessageId,
    /// Its conversation.
    pub thread_id: ThreadId,
    /// Its parsed headers, with sender and subject.
    pub headers: MessageHeaders,
    /// Beginning of its text, as far as known.
    pub snippet: String,
    /// When it came to the mailbox.
    pub received_at: Timestamp,
    /// The server has checked that it comes from the domain of its sender.
    pub from_verified: bool,
    /// The inbox tab its conversation is in.
    pub category: Category,
    /// The user has put the conversation there, and no filter changes that.
    pub category_chosen: bool,
    /// It is still in the inbox.
    pub in_inbox: bool,
    /// It has not been read, here or on another device.
    pub unread: bool,
    /// The user does not want to hear about this conversation.
    pub muted: bool,
    /// Its text is on this device.
    pub body_ready: bool,
    /// The user does not want to hear from the sender.
    pub blocked: bool,
}

/// What to do with new mail. See [`Store::settle_arrivals`].
#[derive(Debug, Clone)]
pub struct Settled {
    /// Which message.
    pub message_id: MessageId,
    /// What the user's rules want, in this order. Concerns this message alone, not its conversation.
    pub actions: Vec<Action>,
}

/// A conversation that has come back because the time the user had chosen has come.
#[derive(Debug, Clone)]
pub struct Woken {
    /// Its account.
    pub account_id: AccountId,
    /// The conversation.
    pub thread_id: ThreadId,
    /// Who wrote last.
    pub from: Address,
    /// Subject of the last message.
    pub subject: String,
    /// Its beginning.
    pub snippet: String,
}

/// Conversations that are to come back.
const SLEEPS: &str =
    "snoozed_until IS NOT NULL AND account_id IN (SELECT id FROM account WHERE enabled = 1)";

impl Store {
    /// Do something with conversations or messages. The result shows at once, and the server is told
    /// through the queue.
    ///
    /// Up to 500 of them change together or not at all. More are done in portions. If a later one fails,
    /// [`Acted::error`] says why, and what is done by then can be undone.
    pub async fn act(&self, target: Target, action: Action) -> Result<Acted> {
        if let Action::Snooze { until } = action
            && until <= self.now()
        {
            return Err(Error::invalid("This time has passed already"));
        }
        let job = match target {
            Target::Threads { ids, view } => Job {
                ids: ids.into_iter().map(|t| t.0).collect(),
                view,
                up_to: i64::MAX,
                messages: false,
            },
            Target::Messages { ids } => Job {
                ids: ids.into_iter().map(|m| m.0).collect(),
                view: None,
                up_to: i64::MAX,
                messages: true,
            },
            Target::Open { id, view, up_to } => Job {
                ids: vec![id.0],
                view,
                up_to: up_to.0,
                messages: false,
            },
            Target::Everything { view, up_to } => Job {
                ids: self.threads_of(&view, up_to.0).await?,
                view: Some(view),
                up_to: up_to.0,
                messages: false,
            },
        };
        let lane = if job.ids.len() > CHUNK {
            Lane::Normal
        } else {
            Lane::Urgent
        };
        let job = Arc::new(job);
        let mut log = None;
        let mut out = Acted::default();
        for start in (0..job.ids.len()).step_by(CHUNK) {
            let (job, action) = (job.clone(), action.clone());
            let done = self
                .write(lane, Commit::Grouped, move |w| {
                    let id = match log {
                        Some(id) => id,
                        None => w.log_action(&action)?,
                    };
                    let ids = job.ids.iter().skip(start).take(CHUNK).copied();
                    let count = if job.messages {
                        w.act_on_messages(id, ids, &action)?
                    } else {
                        w.act_on_threads(id, ids, job.view.as_ref(), job.up_to, &action)?
                    };
                    Ok((id, count, w.take_changes()?))
                })
                .await;
            let (id, count, changes) = match done {
                Ok(done) => done,
                Err(e) if out.count > 0 => {
                    out.error = Some(e);
                    break;
                }
                Err(e) => return Err(e),
            };
            log = Some(id);
            out.count = out.count.saturating_add(count);
            out.changes.merge(changes);
        }
        out.undo = log
            .filter(|_| out.count > 0 && action != Action::DeleteForever)
            .map(ActionId);
        Ok(out)
    }

    /// Take an action back, no matter how much of it the server knows already. What the user has
    /// changed since stays as it is.
    pub async fn undo(&self, id: ActionId) -> Result<Changes> {
        let mut changes = Changes::default();
        let mut inverse = None;
        loop {
            let (log, done, c) = self
                .write(Lane::Urgent, Commit::Grouped, move |w| {
                    let (log, done) = w.undo(id.0, inverse)?;
                    Ok((log, done, w.take_changes()?))
                })
                .await?;
            changes.merge(c);
            if done {
                return Ok(changes);
            }
            inverse = Some(log);
        }
    }

    /// The user is reading this conversation: if it had come back from being snoozed, it takes its
    /// normal place again.
    pub async fn opened(&self, id: ThreadId) -> Result<Changes> {
        let back = move |c: &rusqlite::Connection| -> Res<bool> {
            Ok(
                c.prepare_cached("SELECT 1 FROM thread WHERE id = ?1 AND returned_at IS NOT NULL")?
                    .exists([id.0])?,
            )
        };
        // Opening a conversation should not have to wait for the disk.
        if !self.read(Lane::Urgent, back).await? {
            return Ok(Changes::default());
        }
        self.write(Lane::Urgent, Commit::Grouped, move |w| {
            if let Some(c) = w.choice(id.0)? {
                w.choose(
                    id.0,
                    &Choice {
                        returned_at: None,
                        ..c
                    },
                )?;
            }
            w.take_changes()
        })
        .await
    }

    /// When to call [`Store::wake`] next. Conversations of an account that is switched off sleep on
    /// until it is used again.
    pub async fn next_wakeup(&self) -> Result<Option<Timestamp>> {
        self.read(Lane::Normal, |c| {
            let sql = format!(
                "SELECT min(snoozed_until) FROM thread INDEXED BY thread_snooze WHERE {SLEEPS}"
            );
            Ok(c.prepare_cached(&sql)?.query_row([], |r| r.get(0))?)
        })
        .await
    }

    /// Bring back every conversation whose time has come: into the inbox, unread and at the top.
    ///
    /// If that works only for some of them, those are returned, because nobody else will ever tell of
    /// them. The others are still due, so the next call tries again and says what is wrong.
    pub async fn wake(&self, now: Timestamp) -> Result<(Vec<Woken>, Changes)> {
        let (mut woken, mut changes) = (Vec::new(), Changes::default());
        loop {
            match self.wake_some(now).await {
                Ok(None) => break,
                Ok(Some((some, c))) => {
                    woken.extend(some);
                    changes.merge(c);
                }
                Err(e) if woken.is_empty() && changes.is_empty() => return Err(e),
                Err(_) => break,
            }
        }
        Ok((woken, changes))
    }

    /// `None` if nothing is due.
    async fn wake_some(&self, now: Timestamp) -> Result<Option<(Vec<Woken>, Changes)>> {
        if self.next_wakeup().await?.is_none_or(|t| t > now) {
            return Ok(None);
        }
        let some = self.write(Lane::Normal, Commit::Grouped, move |w| {
            let some = w.wake(now)?;
            Ok((some, w.take_changes()?))
        });
        some.await.map(Some)
    }

    /// New mail that rules and notifications have not seen yet, oldest first. To be asked after a
    /// batch that brought some, and once at the start, because the program may have ended in
    /// between. What nobody has dealt with for a day is not news any more and left out for good.
    pub async fn arrivals(&self, account: AccountId, limit: u32) -> Result<Vec<Arrival>> {
        let old = self.now().saturating_sub(DAY);
        let stale = move |c: &rusqlite::Connection| -> Res<bool> {
            Ok(c.prepare_cached("SELECT 1 FROM message INDEXED BY message_fresh WHERE account_id = ?1 AND fresh < ?2 LIMIT 1")?
                .exists([account.0, old])?)
        };
        if self.read(Lane::Normal, stale).await? {
            self.write(Lane::Normal, Commit::Grouped, move |w| {
                w.conn.execute(
                    "UPDATE message INDEXED BY message_fresh SET fresh = NULL WHERE account_id = ?1 AND fresh < ?2",
                    [account.0, old],
                )?;
                Ok(())
            })
            .await?;
        }
        self.read(Lane::Normal, move |c| {
            let boxes = Boxes::load(c)?;
            let inbox = boxes.account(account.0).and_then(|a| a.role(MailboxRole::Inbox));
            let mut out = Vec::new();
            let mut s = c.prepare_cached(
                "SELECT m.id, m.thread_id, m.snippet, m.category, m.flags, t.muted, m.body IN (1, 3),
                        EXISTS (SELECT 1 FROM message_mailbox p
                                WHERE p.message_id = m.id AND p.mailbox_id = ?2 AND p.state & 2),
                        m.from_email, m.received_at, m.traits, t.chosen_category
                 FROM message m INDEXED BY message_fresh JOIN thread t ON t.id = m.thread_id
                 WHERE m.account_id = ?1 AND m.fresh IS NOT NULL ORDER BY m.id LIMIT ?3",
            )?;
            let mut rows = s.query(params![account.0, inbox, limit])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                let chosen: Option<i64> = r.get(11)?;
                out.push(Arrival {
                    message_id: MessageId(id),
                    thread_id: ThreadId(r.get(1)?),
                    headers: crate::content::read_detail(c, id)?.unwrap_or_default().headers,
                    snippet: r.get(2)?,
                    category: category_from(chosen.map_or_else(|| r.get(3), Ok)?),
                    category_chosen: chosen.is_some(),
                    unread: !flags(r.get(4)?).contains(Flags::SEEN),
                    muted: r.get(5)?,
                    body_ready: r.get(6)?,
                    in_inbox: r.get(7)?,
                    blocked: people::sender(c, &r.get::<_, String>(8)?.to_lowercase())?.blocked,
                    received_at: r.get(9)?,
                    from_verified: r.get::<_, i64>(10)? & traits::VERIFIED != 0,
                });
            }
            Ok(out)
        })
        .await
    }

    /// Carry out what the rules want for new mail, and forget that it was new, in one transaction:
    /// after a crash, either both have happened or neither.
    pub async fn settle_arrivals(
        &self,
        account: AccountId,
        settled: Vec<Settled>,
    ) -> Result<Changes> {
        self.write(Lane::Normal, Commit::Alone, move |w| {
            for s in settled {
                let id = s.message_id.0;
                let fresh = w
                    .conn
                    .prepare_cached(
                        "UPDATE message SET fresh = NULL WHERE id = ?1 AND account_id = ?2 AND fresh IS NOT NULL",
                    )?
                    .execute([id, account.0])?;
                if fresh == 0 {
                    // Deleted, or dealt with already.
                    continue;
                }
                for action in s.actions {
                    if let Action::SetCategory { category, .. } = action {
                        w.conn
                            .prepare_cached("UPDATE message SET category = ?2 WHERE id = ?1")?
                            .execute([id, category_number(category)])?;
                        w.touch_message(id)?;
                        continue;
                    }
                    let log = w.log_action(&action)?;
                    match w.act_on_messages(log, [id], &action) {
                        Ok(_) => {}
                        // A rule can name a mailbox that has disappeared. The mail still has to come in.
                        Err(Fault::App(e)) if !matches!(e.kind, ErrorKind::Storage | ErrorKind::Internal) => {
                            tracing::warn!("a rule could not be applied: {:?}", e.kind);
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            w.take_changes()
        })
        .await
    }
}

/// What [`Store::act`] works on.
struct Job {
    /// Conversations, or messages.
    ids: Vec<i64>,
    view: Option<View>,
    /// What came later has a higher id and is left alone.
    up_to: i64,
    messages: bool,
}

/// What an action has changed about one message.
#[derive(Debug, Default, PartialEq, Eq)]
struct Diff {
    added: Flags,
    removed: Flags,
    entered: BTreeSet<i64>,
    left: BTreeSet<i64>,
    /// It was in Trash or Junk afterwards.
    binned: bool,
}

/// What [`Diff::read`] reads.
const DIFF: &str = "SELECT add_flags, del_flags, entered, \"left\", binned, message_id FROM action_message WHERE action_id = ?1";

impl Diff {
    fn read(r: &rusqlite::Row<'_>) -> Res<Self> {
        Ok(Self {
            added: flags(r.get(0)?),
            removed: flags(r.get(1)?),
            entered: serde_json::from_str(&r.get::<_, String>(2)?)?,
            left: serde_json::from_str(&r.get::<_, String>(3)?)?,
            binned: r.get(4)?,
        })
    }

    /// Another step. What it takes back of an earlier one was no change after all.
    fn add(&mut self, from: &State, to: &State) {
        let (plus, minus) = (to.flags - from.flags, from.flags - to.flags);
        (self.added, self.removed) = (
            (self.added - minus) | (plus - self.removed),
            (self.removed - plus) | (minus - self.added),
        );
        let (plus, minus): (BTreeSet<i64>, BTreeSet<i64>) = (&to.at - &from.at, &from.at - &to.at);
        let entered = &(&self.entered - &minus) | &(&plus - &self.left);
        self.left = &(&self.left - &plus) | &(&minus - &self.entered);
        self.entered = entered;
    }
}

/// What has to be undone in thought to describe an undo that the server refused.
fn inverse(a: &Action) -> Action {
    use Action as A;
    match a {
        A::Archive
        | A::Trash
        | A::Junk
        | A::Move { .. }
        | A::Mute
        | A::Snooze { .. }
        | A::DeleteForever => A::MoveToInbox,
        A::MoveToInbox | A::Unsnooze => A::Archive,
        A::NotJunk => A::Junk,
        A::MarkRead => A::MarkUnread,
        A::MarkUnread => A::MarkRead,
        A::Star => A::Unstar,
        A::Unstar => A::Star,
        A::Important => A::NotImportant,
        A::NotImportant => A::Important,
        A::AddLabel { mailbox_id } => A::RemoveLabel {
            mailbox_id: *mailbox_id,
        },
        A::RemoveLabel { mailbox_id } => A::AddLabel {
            mailbox_id: *mailbox_id,
        },
        A::Unmute => A::Mute,
        A::SetCategory { category, .. } => A::SetCategory {
            category: *category,
            always: false,
        },
    }
}

/// The mailbox of this account that a view shows, if it shows one.
fn place(view: &View, boxes: &Boxes, account: i64) -> Option<i64> {
    let of_role = |r| boxes.account(account).and_then(|a| a.role(r));
    let id = match view {
        View::Mailbox { mailbox_id } => boxes
            .get(mailbox_id.0)
            .filter(|b| b.account == account)
            .map(|b| b.id),
        View::Role { role, .. } => of_role(*role),
        // They are in the inbox; only the user does not want to see them there yet.
        View::Snoozed { .. } => of_role(MailboxRole::Inbox),
        // Whoever searches in the trash and moves something to the inbox means what is in the trash.
        View::Search { query, .. } => Query::parse_at(query, true, 0).0.role().and_then(of_role),
        _ => None,
    };
    // Lists that are about everything, whatever the server keeps under that name.
    let everything = |r| {
        matches!(
            r,
            MailboxRole::All | MailboxRole::Flagged | MailboxRole::Important
        )
    };
    id.filter(|id| !boxes.role(*id).is_some_and(everything))
}

/// What an action means for one conversation.
struct Scene<'a> {
    account: i64,
    boxes: &'a Boxes,
    info: &'a AccountInfo,
    multi: bool,
    /// The mailbox the user is looking at.
    place: Option<i64>,
    /// Messages that can be meant, oldest first.
    pool: Vec<&'a Member>,
    /// The user named these messages rather than their conversation.
    exact: bool,
}

impl<'a> Scene<'a> {
    fn role(&self, r: MailboxRole) -> Option<i64> {
        self.info.role(r)
    }

    /// Those the user is looking at, or all if there are none.
    fn here(&self) -> Vec<&'a Member> {
        let here: Vec<_> = self
            .pool
            .iter()
            .copied()
            .filter(|m| self.place.is_some_and(|p| m.is_in(p)))
            .collect();
        if here.is_empty() {
            self.pool.clone()
        } else {
            here
        }
    }

    /// Those that are filed somewhere else when the conversation is: what the user is looking at,
    /// else what has come in. The user's own messages stay in Sent unless nothing else is there.
    fn movable(&self) -> Vec<&'a Member> {
        let in_place = |m: &&Member| self.place.is_some_and(|p| m.is_in(p));
        if self.exact || self.pool.iter().any(in_place) {
            return self.here();
        }
        let received: Vec<_> = self
            .pool
            .iter()
            .copied()
            .filter(|m| !m.is_outgoing(self.boxes))
            .collect();
        if received.is_empty() {
            self.pool.clone()
        } else {
            received
        }
    }

    /// The last message, with its copies: the one that stands for the conversation.
    fn newest(&self, received: bool) -> Vec<&'a Member> {
        if self.exact {
            return self.pool.clone();
        }
        let here = self.here();
        let incoming = here
            .iter()
            .rfind(|m| !received || !m.is_outgoing(self.boxes));
        let Some(group) = incoming.or(here.last()).map(|m| m.group) else {
            return Vec::new();
        };
        self.pool
            .iter()
            .copied()
            .filter(|m| m.group == group)
            .collect()
    }

    /// Mailboxes that keep a message from being nowhere.
    fn holds(&self, m: i64) -> bool {
        self.multi || self.boxes.is_folder(m)
    }

    /// Into this mailbox and out of all others. What is a mere mark stays with the message.
    fn into(&self, at: &BTreeSet<i64>, to: i64) -> BTreeSet<i64> {
        let marks = at.iter().copied().filter(|m| !self.holds(*m));
        marks.chain([to]).collect()
    }

    /// Into this mailbox as well, if it can be in several.
    fn also(&self, at: &BTreeSet<i64>, to: i64) -> BTreeSet<i64> {
        let discarded = at.iter().any(|m| self.boxes.is_bin(*m));
        if self.holds(to) && (!self.multi || discarded) {
            return self.into(at, to);
        }
        at.iter().copied().chain([to]).collect()
    }

    /// The archive is the place of what is in no other. `to`: where the message goes instead.
    fn unarchive(&self, at: &mut BTreeSet<i64>, to: i64) {
        if self.multi
            && let Some(archive) = self.role(MailboxRole::Archive).filter(|a| *a != to)
        {
            at.remove(&archive);
        }
    }

    /// Out of these mailboxes, and into `rest` if it would be nowhere otherwise.
    fn without(&self, at: &BTreeSet<i64>, out_of: &[i64], rest: i64) -> BTreeSet<i64> {
        let mut at: BTreeSet<i64> = at.iter().copied().filter(|m| !out_of.contains(m)).collect();
        if !at.iter().any(|m| self.holds(*m)) {
            at.insert(rest);
        }
        at
    }
}

impl Work<'_> {
    /// Start an action under which changes are noted. For [`Work::act_on_messages`].
    pub fn log_action(&mut self, action: &Action) -> Res<i64> {
        self.conn
            .prepare_cached("INSERT INTO action(at, what) VALUES(?1, ?2)")?
            .execute(params![self.now, serde_json::to_string(action)?])?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Returns the number of conversations that changed.
    pub fn act_on_threads(
        &mut self,
        log: i64,
        threads: impl IntoIterator<Item = i64>,
        view: Option<&View>,
        up_to: i64,
        action: &Action,
    ) -> Res<u32> {
        let mut done = BTreeSet::new();
        let mut count = 0;
        for t in threads {
            let t = self.current_thread(t)?;
            if done.insert(t) && self.act_on(log, t, None, view, up_to, action)? {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Do something with single messages, together with their copies. Returns the number of
    /// conversations that changed.
    pub fn act_on_messages(
        &mut self,
        log: i64,
        ids: impl IntoIterator<Item = i64>,
        action: &Action,
    ) -> Res<u32> {
        let mut by_thread: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
        for id in ids {
            let thread: Option<i64> = self
                .conn
                .prepare_cached("SELECT thread_id FROM message WHERE id = ?1")?
                .query_row([id], |r| r.get(0))
                .optional()?;
            if let Some(t) = thread {
                by_thread.entry(t).or_default().insert(id);
            }
        }
        let mut count = 0;
        for (thread, ids) in by_thread {
            if self.act_on(log, thread, Some(&ids), None, i64::MAX, action)? {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Carry out an action for one conversation, or only for the messages in `picked` and their
    /// copies. Returns whether anything changed.
    fn act_on(
        &mut self,
        log: i64,
        thread: i64,
        picked: Option<&BTreeSet<i64>>,
        view: Option<&View>,
        up_to: i64,
        action: &Action,
    ) -> Res<bool> {
        // What an earlier action in this transaction did has to be visible.
        self.flush()?;
        let boxes = self.boxes()?;
        let Some((account, all)) = members(self.conn, &boxes, thread)? else {
            return Ok(false);
        };
        let Some(info) = boxes.account(account) else {
            return Ok(false);
        };
        let place = view.and_then(|v| place(v, &boxes, account));
        let bin = place.filter(|p| boxes.is_bin(*p));
        // A message is meant wherever it is, also if one of its copies was found later.
        let known: BTreeSet<_> = all
            .iter()
            .filter(|m| m.id <= up_to)
            .map(|m| m.group)
            .collect();
        let mut pool: Vec<&Member> = all.iter().filter(|m| known.contains(&m.group)).collect();
        if let Some(ids) = picked {
            let groups: BTreeSet<_> = pool
                .iter()
                .filter(|m| ids.contains(&m.id))
                .map(|m| m.group)
                .collect();
            pool.retain(|m| groups.contains(&m.group));
        } else if let Some(bin) =
            bin.filter(|b| !action.is_about_conversation() || pool.iter().any(|m| m.is_in(*b)))
        {
            // What the user decides about a conversation counts even if it has left the bin meanwhile.
            pool.retain(|m| m.is_in(bin));
        } else if *action != Action::DeleteForever && pool.iter().any(|m| !m.discarded) {
            pool.retain(|m| !m.discarded);
        }
        if pool.is_empty() {
            return Ok(false);
        }
        let multi = info.caps.multi_mailbox;
        let scene = Scene {
            account,
            boxes: &boxes,
            info,
            multi,
            place,
            pool,
            exact: picked.is_some(),
        };
        let action = self.resolve_action(&scene, action)?;

        let decided = match picked {
            // Rules and single messages do not decide about the conversation.
            Some(_) if !action.is_about_conversation() => false,
            _ => self.decide(log, thread, &scene, &action)?,
        };
        if action == Action::DeleteForever {
            let doomed: Vec<i64> = scene
                .pool
                .iter()
                .filter(|m| m.discarded)
                .map(|m| m.id)
                .collect();
            for id in &doomed {
                if let Some(row) = self.row(*id)? {
                    self.delete_for_good(&row, Some(log))?;
                }
            }
            return Ok(decided || !doomed.is_empty());
        }
        let mut changed = false;
        for (id, to) in self.outcome(&scene, &action)? {
            changed |= self.change(id, to, log)?;
        }
        Ok(changed || decided)
    }

    /// Moving something into the trash is throwing it away, however the user puts it.
    fn resolve_action(&mut self, scene: &Scene<'_>, action: &Action) -> Res<Action> {
        let (mailbox_id, adding) = match action {
            Action::Move { mailbox_id } => (*mailbox_id, true),
            Action::AddLabel { mailbox_id } => (*mailbox_id, true),
            Action::RemoveLabel { mailbox_id } => (*mailbox_id, false),
            _ => return Ok(action.clone()),
        };
        let Some(b) = scene.boxes.get(mailbox_id.0).filter(|b| !b.gone) else {
            return Err(Error::not_found("This mailbox no longer exists").into());
        };
        if b.account != scene.account {
            return Err(Error::invalid("Messages can only be moved within their account").into());
        }
        let is_move = matches!(action, Action::Move { .. });
        if !is_move && !scene.multi && b.is_folder() {
            return Err(
                Error::unsupported("In this account, a message can only be in one folder").into(),
            );
        }
        Ok(match (b.role, adding) {
            (Some(MailboxRole::Trash), true) => Action::Trash,
            (Some(MailboxRole::Junk), true) => Action::Junk,
            (Some(MailboxRole::Inbox), true) => Action::MoveToInbox,
            (Some(MailboxRole::Inbox), false) => Action::Archive,
            _ => action.clone(),
        })
    }

    /// Record what the user has decided about the conversation as a whole.
    fn decide(&mut self, log: i64, thread: i64, scene: &Scene<'_>, action: &Action) -> Res<bool> {
        let old = self.choice(thread)?.unwrap_or_default();
        let mut new = old.clone();
        let mut learned = false;
        match action {
            Action::Mute => (new.muted, new.snoozed_until, new.returned_at) = (true, None, None),
            Action::Unmute => new.muted = false,
            Action::Snooze { until } => (new.snoozed_until, new.returned_at) = (Some(*until), None),
            // Whoever files it is done with it.
            Action::Unsnooze
            | Action::MoveToInbox
            | Action::Archive
            | Action::Trash
            | Action::Junk
            | Action::Move { .. } => {
                (new.snoozed_until, new.returned_at) = (None, None);
            }
            Action::SetCategory { category, always } => {
                let current: Option<i64> = self
                    .conn
                    .prepare_cached("SELECT category FROM thread WHERE id = ?1")?
                    .query_row([thread], |r| r.get(0))
                    .optional()?;
                let wanted = category_number(*category);
                if current != Some(wanted) {
                    new.category = Some(wanted);
                }
                if *always && let Some(from) = scene.newest(true).first() {
                    learned = self.teach(log, from, wanted)?;
                }
            }
            _ => {}
        }
        if new == old {
            // The sender may have been learned all the same, and that is something to undo.
            return Ok(learned);
        }
        self.conn
            .prepare_cached(
                "INSERT INTO action_thread(action_id, thread_id, before, after) VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT DO UPDATE SET after = excluded.after",
            )?
            .execute(params![log, thread, serde_json::to_string(&old)?, serde_json::to_string(&new)?])?;
        self.choose(thread, &new)?;
        Ok(true)
    }

    /// From now on, mail from this sender goes to this tab. Returns whether that is new.
    fn teach(&mut self, log: i64, from: &Member, category: i64) -> Res<bool> {
        let email = from.from_email.to_lowercase();
        if email.is_empty() {
            return Ok(false);
        }
        let contact = people::row_for(self.conn, &email)?;
        let former: Option<i64> = self
            .conn
            .prepare_cached("SELECT category FROM contact WHERE id = ?1")?
            .query_row([contact], |r| r.get(0))?;
        if former == Some(category) {
            return Ok(false);
        }
        self.conn
            .prepare_cached("UPDATE contact SET category = ?2 WHERE id = ?1")?
            .execute([contact, category])?;
        let json: String =
            self.conn
                .query_row("SELECT senders FROM action WHERE id = ?1", [log], |r| {
                    r.get(0)
                })?;
        let mut senders: Vec<(String, Option<i64>)> = serde_json::from_str(&json)?;
        if senders.iter().all(|(e, _)| *e != email) {
            senders.push((email, former));
            self.conn.execute(
                "UPDATE action SET senders = ?2 WHERE id = ?1",
                params![log, serde_json::to_string(&senders)?],
            )?;
        }
        Ok(true)
    }

    /// Which messages change, and how the user sees them afterwards.
    fn outcome(&mut self, s: &Scene<'_>, action: &Action) -> Res<Vec<(i64, State)>> {
        use MailboxRole::{Drafts, Inbox, Junk, Trash};
        let state = |m: &Member| State {
            flags: m.flags,
            at: m.at.iter().copied().collect(),
        };
        let marked = |of: Vec<&Member>, add: Flags, remove: Flags| -> Vec<(i64, State)> {
            of.into_iter()
                .map(|m| {
                    (
                        m.id,
                        State {
                            flags: (m.flags | add) - remove,
                            ..state(m)
                        },
                    )
                })
                .collect()
        };
        let none = Flags::empty();
        let inbox = s.role(Inbox);
        let is_draft = |m: &&&Member| m.has_role(s.boxes, Drafts);
        // What is in the outbox has no place that could be changed.
        let filed = |of: Vec<&Member>| {
            of.into_iter()
                .filter(|m| !m.at.is_empty())
                .map(|m| (m.id, state(m)))
                .collect()
        };

        Ok(match action {
            Action::MarkRead => marked(s.pool.clone(), Flags::SEEN, none),
            Action::Unstar => marked(s.pool.clone(), none, Flags::FLAGGED),
            Action::NotImportant => marked(s.pool.clone(), none, Flags::IMPORTANT),
            Action::MarkUnread => marked(s.newest(true), none, Flags::SEEN),
            Action::Star => marked(s.newest(false), Flags::FLAGGED, none),
            Action::Important => marked(s.newest(false), Flags::IMPORTANT, none),

            Action::Archive | Action::Mute => {
                // A folder that is not the inbox is left as well, if that is where the user is.
                let ordinary = |p: &i64| {
                    s.boxes
                        .role(*p)
                        .is_none_or(|r| matches!(r, Inbox | Trash | Junk))
                };
                let from = s
                    .place
                    .filter(|p| ordinary(p) && (!s.multi || s.boxes.is_bin(*p)))
                    .or(inbox);
                let from = if *action == Action::Mute { inbox } else { from };
                let mut out: Vec<(i64, State)> = filed(s.pool.clone());
                out.retain(|(_, st)| from.is_some_and(|f| st.at.contains(&f)));
                self.archive(s.account, &mut out, from, s)?;
                out
            }
            Action::MoveToInbox | Action::Unsnooze => {
                let to = self.ensure_role(s.account, Inbox)?;
                let came_back = s.pool.iter().any(|m| m.is_in(to));
                if *action == Action::Unsnooze && came_back {
                    return Ok(Vec::new());
                }
                let mut out: Vec<(i64, State)> = filed(s.movable());
                for (_, st) in &mut out {
                    if !st.at.contains(&to) {
                        st.at = s.also(&st.at, to);
                        s.unarchive(&mut st.at, to);
                    }
                }
                out
            }
            Action::Trash => {
                let of = if s.multi && !s.place.is_some_and(|p| s.boxes.role(p) == Some(Drafts)) {
                    s.pool.clone()
                } else {
                    s.here()
                };
                // Something the user is still writing is not thrown away along with the rest.
                let here = |m: &&&Member| s.exact || s.place.is_some_and(|p| m.is_in(p));
                let finished: Vec<&Member> = of
                    .iter()
                    .filter(|m| !is_draft(m) || here(m))
                    .copied()
                    .collect();
                let to = self.ensure_role(s.account, Trash)?;
                let mut out: Vec<(i64, State)> =
                    filed(if finished.is_empty() { of } else { finished });
                for (_, st) in &mut out {
                    st.at = s.into(&st.at, to);
                }
                out
            }
            Action::Junk => {
                let mut of = s.movable();
                // What the user has sent is not junk, unless nothing else can be meant.
                if !s.exact && of.iter().any(|m| !m.is_outgoing(s.boxes)) {
                    of.retain(|m| !m.is_outgoing(s.boxes));
                }
                let to = self.ensure_role(s.account, Junk)?;
                let mut out: Vec<(i64, State)> = filed(of);
                for (_, st) in &mut out {
                    st.at = s.into(&st.at, to);
                    st.flags = (st.flags | Flags::JUNK) - Flags::NOT_JUNK;
                }
                out
            }
            Action::NotJunk => {
                let junk = s.role(Junk);
                let to = self.ensure_role(s.account, Inbox)?;
                let mut out: Vec<(i64, State)> = filed(s.pool.clone());
                out.retain(|(_, st)| junk.is_some_and(|j| st.at.contains(&j)));
                for (_, st) in &mut out {
                    st.at = s.into(&st.at, to);
                    st.flags = (st.flags | Flags::NOT_JUNK) - Flags::JUNK;
                }
                out
            }
            Action::Move {
                mailbox_id: MailboxId(to),
            } => {
                let mut out: Vec<(i64, State)> = filed(s.movable());
                if s.holds(*to) && !s.multi {
                    out.iter_mut()
                        .for_each(|(_, st)| st.at = s.into(&st.at, *to));
                    return Ok(out);
                }
                for (_, st) in &mut out {
                    st.at = s.also(&st.at, *to);
                    s.unarchive(&mut st.at, *to);
                }
                // Out of the inbox, and out of the label the user is looking at.
                let label = s
                    .place
                    .filter(|p| s.multi && p != to && s.boxes.role(*p).is_none());
                self.archive(s.account, &mut out, inbox, s)?;
                self.archive(s.account, &mut out, label, s)?;
                out
            }
            Action::AddLabel { mailbox_id } => {
                let mut out: Vec<(i64, State)> = filed(
                    s.pool
                        .iter()
                        .copied()
                        .filter(|m| s.exact || !is_draft(&m))
                        .collect(),
                );
                out.iter_mut()
                    .for_each(|(_, st)| st.at = s.also(&st.at, mailbox_id.0));
                out
            }
            Action::RemoveLabel { mailbox_id } => {
                let mut out: Vec<(i64, State)> = filed(s.pool.clone());
                out.retain(|(_, st)| st.at.contains(&mailbox_id.0));
                self.archive(s.account, &mut out, Some(mailbox_id.0), s)?;
                out
            }
            Action::DeleteForever
            | Action::Unmute
            | Action::Snooze { .. }
            | Action::SetCategory { .. } => Vec::new(),
        })
    }

    /// Take messages out of a mailbox. One that would be nowhere then goes to the archive, which is
    /// created if nobody has needed it before.
    fn archive(
        &mut self,
        account: i64,
        of: &mut [(i64, State)],
        from: Option<i64>,
        s: &Scene<'_>,
    ) -> Res<()> {
        let Some(from) = from else { return Ok(()) };
        for (_, st) in of.iter_mut().filter(|(_, st)| st.at.contains(&from)) {
            let homeless = !st.at.iter().any(|m| *m != from && s.holds(*m));
            // Without a need, `rest` is not looked at.
            let rest = if homeless {
                self.archive_of(account)?
            } else {
                from
            };
            st.at = s.without(&st.at, &[from], rest);
        }
        Ok(())
    }

    /// Where messages go that are nowhere else. Google has "All mail" for this.
    fn archive_of(&mut self, account: i64) -> Res<i64> {
        let boxes = self.boxes()?;
        let all = boxes
            .account(account)
            .filter(|a| a.caps.multi_mailbox)
            .and_then(|a| a.role(MailboxRole::All));
        match all {
            Some(id) => Ok(id),
            None => self.ensure_role(account, MailboxRole::Archive),
        }
    }

    /// Show a message like this from now on, and note what has changed.
    fn change(&mut self, id: i64, mut to: State, log: i64) -> Res<bool> {
        let Some(row) = self.row(id)? else {
            return Ok(false);
        };
        let boxes = self.boxes()?;
        boxes.with_shape(row.account, |shape| shape.complete(&mut to.at));
        let from = row.shown();
        if from == to {
            return Ok(false);
        }
        // One action can change a message in several steps. Only what they come to is undone.
        let mut diff = self.logged(log, id)?.unwrap_or_default();
        diff.add(&from, &to);
        diff.binned = to.at.iter().any(|m| boxes.is_bin(*m));
        let list = |of: &BTreeSet<i64>| serde_json::to_string(of);
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO action_message(action_id, message_id, add_flags, del_flags, entered, \"left\", binned)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .execute(params![
                log,
                id,
                diff.added.bits(),
                diff.removed.bits(),
                list(&diff.entered)?,
                list(&diff.left)?,
                diff.binned,
            ])?;
        self.aim(&row, &to, Some(log))?;
        Ok(true)
    }

    /// What an action has changed about a message so far.
    fn logged(&self, log: i64, id: i64) -> Res<Option<Diff>> {
        let mut s = self
            .conn
            .prepare_cached(&format!("{DIFF} AND message_id = ?2"))?;
        s.query([log, id])?.next()?.map(Diff::read).transpose()
    }

    /// A message has arrived in a conversation the user does not want to hear about.
    pub fn leave_inbox(&mut self, row: &Row) -> Res<()> {
        let log = self.log_action(&Action::Mute)?;
        self.stale(row.id);
        self.act_on(
            log,
            row.thread,
            Some(&BTreeSet::from([row.id])),
            None,
            i64::MAX,
            &Action::Archive,
        )?;
        Ok(())
    }

    /// Returns under which action the changes were made, and whether everything is done.
    pub fn undo(&mut self, id: i64, inverse_log: Option<i64>) -> Res<(i64, bool)> {
        let action: Option<(String, String)> = self
            .conn
            .prepare_cached("SELECT what, senders FROM action WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((what, senders)) = action else {
            return Err(Error::not_found("This can no longer be undone").into());
        };
        let log = match inverse_log {
            Some(log) => log,
            None => {
                let log = self.log_action(&inverse(&serde_json::from_str(&what)?))?;
                self.undo_decisions(
                    id,
                    &serde_json::from_str::<Vec<(String, Option<i64>)>>(&senders)?,
                )?;
                log
            }
        };

        let mut messages = Vec::new();
        let mut s = self
            .conn
            .prepare_cached(&format!("{DIFF} ORDER BY message_id LIMIT ?2"))?;
        let mut rows = s.query([id, CHUNK as i64])?;
        while let Some(r) = rows.next()? {
            messages.push((r.get(5)?, Diff::read(r)?));
        }
        let done = messages.len() < CHUNK;
        for (message, diff) in messages {
            self.undo_message(message, id, diff, log)?;
            self.conn
                .prepare_cached(
                    "DELETE FROM action_message WHERE action_id = ?1 AND message_id = ?2",
                )?
                .execute([id, message])?;
        }
        if done {
            self.restore_discarded(id)?;
            self.conn
                .prepare_cached("DELETE FROM action WHERE id = ?1")?
                .execute([id])?;
        }
        Ok((log, done))
    }

    fn undo_message(&mut self, id: i64, action: i64, diff: Diff, log: i64) -> Res<()> {
        self.flush()?;
        let Some(row) = self.row(id)? else {
            return Ok(());
        };
        let boxes = self.boxes()?;
        let mut to = row.shown();
        to.flags = (to.flags - diff.added) | diff.removed;
        if !row.exists() {
            // Nobody knows where it is at the moment. What was not sent yet is forgotten; if the
            // rest has been done, this is why the message is not where it was.
            self.conn
                .prepare_cached(
                    "DELETE FROM op WHERE message_id = ?1 AND action_id = ?2 AND busy IS NULL AND sent IS NULL
                       AND kind IN (2, 3)",
                )?
                .execute([id, action])?;
        }
        // Only if it is still where the action has put it. Otherwise somebody has moved it since.
        let thrown_away = !diff.binned && to.at.iter().any(|m| boxes.is_bin(*m));
        if !to.at.is_empty() && diff.entered.is_subset(&to.at) && !thrown_away {
            let back = diff
                .left
                .into_iter()
                .filter(|m| boxes.get(*m).is_some_and(|b| !b.gone));
            let at: BTreeSet<i64> = to
                .at
                .difference(&diff.entered)
                .copied()
                .chain(back)
                .collect();
            let multi = boxes.is_multi(row.account);
            if at.iter().any(|m| multi || boxes.is_folder(*m)) {
                to.at = at;
            }
        }
        self.change(id, to, log)?;
        self.stale(id);
        Ok(())
    }

    /// Restore what was decided about conversations and senders, as far as it is still so.
    fn undo_decisions(&mut self, id: i64, senders: &[(String, Option<i64>)]) -> Res<()> {
        let threads = self
            .conn
            .prepare_cached(
                "DELETE FROM action_thread WHERE action_id = ?1 RETURNING thread_id, before, after",
            )?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<(i64, String, String)>>>()?;
        for (thread, before, after) in threads {
            let Some(mut now) = self.choice(thread)? else {
                continue;
            };
            let (before, after): (Choice, Choice) = (
                serde_json::from_str(&before)?,
                serde_json::from_str(&after)?,
            );
            if now.category == after.category {
                now.category = before.category;
            }
            if now.muted == after.muted {
                now.muted = before.muted;
            }
            if now.snoozed_until == after.snoozed_until && now.returned_at == after.returned_at {
                (now.snoozed_until, now.returned_at) = (before.snoozed_until, before.returned_at);
            }
            self.choose(thread, &now)?;
        }
        for (email, former) in senders {
            let contact = people::row_for(self.conn, email)?;
            self.conn
                .prepare_cached("UPDATE contact SET category = ?2 WHERE id = ?1")?
                .execute(params![contact, former])?;
            people::sweep(self.conn, contact)?;
        }
        Ok(())
    }

    fn wake(&mut self, now: Timestamp) -> Res<Vec<Woken>> {
        let due = self
            .conn
            .prepare_cached(&format!(
                "SELECT id FROM thread INDEXED BY thread_snooze WHERE {SLEEPS} AND snoozed_until <= ?1
                 ORDER BY snoozed_until LIMIT ?2"
            ))?
            .query_map([now, CHUNK as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        let mut out = Vec::new();
        let log = self.log_action(&Action::Unsnooze)?;
        for thread in due {
            let Some(old) = self.choice(thread)? else {
                continue;
            };
            let boxes = self.boxes()?;
            let found = members(self.conn, &boxes, thread)?;
            let live = found.as_ref().map(|(account, all)| {
                (
                    *account,
                    all.iter()
                        .filter(|m| !m.discarded && !m.at.is_empty())
                        .collect::<Vec<_>>(),
                )
            });
            let Some((account, live)) = live.filter(|(_, live)| !live.is_empty()) else {
                // Thrown away in the meantime.
                self.choose(
                    thread,
                    &Choice {
                        snoozed_until: None,
                        returned_at: None,
                        ..old
                    },
                )?;
                continue;
            };
            self.choose(
                thread,
                &Choice {
                    snoozed_until: None,
                    returned_at: old.snoozed_until,
                    ..old
                },
            )?;
            let last = live
                .iter()
                .rfind(|m| !m.is_outgoing(&boxes))
                .or(live.last());
            let Some(last) = last else { continue };
            let copies: BTreeSet<i64> = live
                .iter()
                .filter(|m| m.group == last.group)
                .map(|m| m.id)
                .collect();
            self.act_on(
                log,
                thread,
                Some(&copies),
                None,
                i64::MAX,
                &Action::MarkUnread,
            )?;
            let inbox = boxes
                .account(account)
                .and_then(|a| a.role(MailboxRole::Inbox));
            if !live.iter().any(|m| inbox.is_some_and(|i| m.is_in(i))) {
                self.act_on(
                    log,
                    thread,
                    Some(&BTreeSet::from([last.id])),
                    None,
                    i64::MAX,
                    &Action::Unsnooze,
                )?;
            }
            out.push(Woken {
                account_id: AccountId(account),
                thread_id: ThreadId(thread),
                from: Address {
                    name: last.from_name.clone(),
                    email: last.from_email.clone(),
                },
                subject: last.subject.clone(),
                snippet: last.snippet.clone(),
            });
        }
        Ok(out)
    }
}

/// Whether an action concerns the conversation even if the user points at one message.
trait AboutConversation {
    fn is_about_conversation(&self) -> bool;
}

impl AboutConversation for Action {
    fn is_about_conversation(&self) -> bool {
        matches!(
            self,
            Action::Mute | Action::Unmute | Action::Snooze { .. } | Action::SetCategory { .. }
        )
    }
}
