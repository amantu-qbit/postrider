//! Filters: a query and what to do with new mail that matches it. Which messages match is decided by
//! [`Store::matching`], what happens to them by [`Store::settle_arrivals`].

use crate::accounts::was_deleted;
use crate::db::{Commit, Lane};
use crate::fault::{Fault, Res};
use crate::roles::role_number;
use crate::text::one_line;
use crate::{Acted, Store};
use pr_types::api::{Action, Rule};
use pr_types::{AccountId, ActionId, Error, ErrorKind, MailboxRole, MessageId, Result, RuleId};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;

/// Created with the others when the database is made.
pub(crate) const TABLES: &str = r"
CREATE TABLE rule(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  position INTEGER NOT NULL,
  account_id INTEGER,                -- NULL: every account
  content TEXT NOT NULL              -- JSON api::Rule
) STRICT;
";

/// More would mean that every new message is compared with thousands of queries.
const MOST: i64 = 1000;

/// Messages per transaction when filters are run over what is there.
const PORTION: usize = crate::portion(200);

impl Store {
    /// In the order in which they are applied.
    pub async fn rules(&self) -> Result<Vec<Rule>> {
        self.read(Lane::Urgent, read_rules).await
    }

    /// Create one (id 0), which goes to the end, or change it. Its position is not taken over; see
    /// [`Store::order_rules`]. One that was deleted returns to its place.
    pub async fn save_rule(&self, mut rule: Rule) -> Result<Rule> {
        rule.name = one_line(&rule.name, 200);
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let account = rule.account_id.map(|a| a.0);
            if rule.id.0 == 0 {
                let (count, last): (i64, i64) = w.conn.query_row(
                    "SELECT count(*), ifnull(max(position), -1) FROM rule",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                if count >= MOST {
                    return Err(Error::invalid("There are too many filters").into());
                }
                w.conn.execute(
                    "INSERT INTO rule(position, account_id, content) VALUES(?1, ?2, ?3)",
                    params![last + 1, account, serde_json::to_string(&rule)?],
                )?;
                rule.id = RuleId(w.conn.last_insert_rowid());
            } else {
                let n = w.conn.execute(
                    "UPDATE rule SET account_id = ?2, content = ?3 WHERE id = ?1",
                    params![rule.id.0, account, serde_json::to_string(&rule)?],
                )?;
                if n == 0 && !was_deleted(w.conn, "rule", rule.id.0)? {
                    return Err(Error::not_found("This filter no longer exists").into());
                }
                if n == 0 {
                    let mut all: Vec<i64> =
                        read_rules(w.conn)?.into_iter().map(|r| r.id.0).collect();
                    all.insert(all.len().min(rule.position as usize), rule.id.0);
                    w.conn.execute(
                        "INSERT INTO rule(id, position, account_id, content) VALUES(?1, 0, ?2, ?3)",
                        params![rule.id.0, account, serde_json::to_string(&rule)?],
                    )?;
                    number(w.conn, all)?;
                }
            }
            let id = rule.id;
            read_rules(w.conn)?
                .into_iter()
                .find(|r| r.id == id)
                .ok_or_else(|| crate::fault::damaged().into())
        })
        .await
    }

    /// Delete one.
    pub async fn delete_rule(&self, id: RuleId) -> Result<()> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.conn.execute("DELETE FROM rule WHERE id = ?1", [id.0])?;
            Ok(())
        })
        .await
    }

    /// Bring them into this order. Those that are not named keep theirs, behind the others.
    pub async fn order_rules(&self, ids: Vec<RuleId>) -> Result<()> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let mut all: Vec<i64> = read_rules(w.conn)?.into_iter().map(|r| r.id.0).collect();
            // The sort is stable.
            all.sort_by_key(|id| ids.iter().position(|i| i.0 == *id).unwrap_or(usize::MAX));
            number(w.conn, all)
        })
        .await
    }

    /// The next messages after `after`, by id, of one account or of all: for running a filter over
    /// what is there. Those in Trash and Junk are left out, and so is what the user has written, unless
    /// it has come to the inbox as well. For one mailbox, see [`Store::messages_after`].
    pub async fn messages_of(
        &self,
        account: Option<AccountId>,
        after: MessageId,
        limit: u32,
    ) -> Result<Vec<MessageId>> {
        self.read(Lane::Normal, move |c| {
            // What decides is the mailbox with the lowest number: that of a bin, of the inbox, of what the
            // user has written, or any other. A message that is nowhere has none.
            let mut s = c.prepare_cached(
                "SELECT m.id FROM message m WHERE m.id > ?1 AND m.account_id = ifnull(?2, m.account_id)
                 AND (SELECT min(CASE WHEN b.role IN (?3, ?4) THEN 1 WHEN b.role = ?5 THEN 2 WHEN b.role IN (?6, ?7) THEN 3
                        ELSE 4 END)
                      FROM message_mailbox p JOIN mailbox b ON b.id = p.mailbox_id
                      WHERE p.message_id = m.id AND p.state & 2) IN (2, 4)
                 ORDER BY m.id LIMIT ?8",
            )?;
            use MailboxRole::{Drafts, Inbox, Junk, Sent, Trash};
            let [trash, junk, inbox, sent, drafts] = [Trash, Junk, Inbox, Sent, Drafts].map(role_number);
            let account = account.map(|a| a.0);
            let ids = s.query_map(params![after.0, account, trash, junk, inbox, sent, drafts, limit], |r| {
                Ok(MessageId(r.get(0)?))
            })?;
            Ok(ids.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Carry out actions on single messages, in portions, with one undo for all of them. What a
    /// message does not allow is left out, so that one odd message does not stop the others. If a later
    /// portion fails, [`Acted::error`] says why.
    pub async fn act_on_each(&self, work: Vec<(MessageId, Vec<Action>)>) -> Result<Acted> {
        let mut out = Acted::default();
        let mut log = None;
        let mut conversations = BTreeSet::new();
        let mut work = work
            .into_iter()
            .filter(|(_, actions)| !actions.is_empty())
            .peekable();
        while work.peek().is_some() {
            let some: Vec<_> = work.by_ref().take(PORTION).collect();
            let done = self
                .write(Lane::Normal, Commit::Grouped, move |w| {
                    let mut threads = Vec::new();
                    let mut id = log;
                    for (message, actions) in some {
                        let mut changed = false;
                        for action in actions {
                            let log = match id {
                                Some(id) => id,
                                None => *id.insert(w.log_action(&action)?),
                            };
                            match w.act_on_messages(log, [message.0], &action) {
                                Ok(n) => changed |= n > 0,
                                Err(Fault::App(e))
                                    if !matches!(
                                        e.kind,
                                        ErrorKind::Storage | ErrorKind::Internal
                                    ) =>
                                {
                                    tracing::warn!("a filter could not be applied: {:?}", e.kind);
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        if changed {
                            threads.extend(w.row(message.0)?.map(|r| r.thread));
                        }
                    }
                    Ok((id, threads, w.take_changes()?))
                })
                .await;
            let (id, threads, changes) = match done {
                Ok(done) => done,
                Err(e) if !conversations.is_empty() => {
                    out.error = Some(e);
                    break;
                }
                Err(e) => return Err(e),
            };
            log = id;
            conversations.extend(threads);
            out.changes.merge(changes);
        }
        out.count = u32::try_from(conversations.len()).unwrap_or(u32::MAX);
        out.undo = log.filter(|_| out.count > 0).map(ActionId);
        Ok(out)
    }
}

fn number(c: &Connection, in_order: Vec<i64>) -> Res<()> {
    for (position, id) in (0i64..).zip(in_order) {
        c.execute(
            "UPDATE rule SET position = ?2 WHERE id = ?1",
            [id, position],
        )?;
    }
    Ok(())
}

fn read_rules(c: &Connection) -> Res<Vec<Rule>> {
    let mut s = c.prepare_cached("SELECT id, content FROM rule ORDER BY position, id")?;
    let mut rows = s.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        // One that a newer version has written may contain things we cannot do. It is not ours to
        // carry out half of it.
        let Ok(mut rule) = serde_json::from_str::<Rule>(&r.get::<_, String>(1)?) else {
            tracing::warn!("a filter is left out, because this version does not understand it");
            continue;
        };
        rule.id = RuleId(r.get(0)?);
        rule.position = u32::try_from(out.len()).unwrap_or(u32::MAX);
        out.push(rule);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, block_on, open};
    use pr_types::ErrorKind;
    use pr_types::api::RuleAction;

    fn rule(id: i64, name: &str) -> Rule {
        Rule {
            id: RuleId(id),
            name: name.into(),
            enabled: true,
            account_id: None,
            query: "from:x".into(),
            actions: vec![RuleAction::Star],
            stop: false,
            position: 0,
            on_server: false,
            server_note: None,
        }
    }

    #[test]
    fn filters_keep_their_order() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let mut ids = Vec::new();
            for n in ["a", "b", "c", "d"] {
                ids.push(s.save_rule(rule(0, n)).await.unwrap().id);
            }
            let names = async || {
                s.rules()
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|r| r.name)
                    .collect::<String>()
            };
            s.order_rules(vec![ids[2], ids[0], RuleId(77)])
                .await
                .unwrap();
            assert_eq!(names().await, "cabd");
            assert_eq!(
                s.save_rule(rule(ids[0].0, "A")).await.unwrap().position,
                1,
                "its place stays"
            );
            s.delete_rule(ids[2]).await.unwrap();
            assert_eq!(s.save_rule(rule(0, "e")).await.unwrap().position, 3);
            assert_eq!(names().await, "Abde");
            assert_eq!(
                s.save_rule(rule(99, "c")).await.unwrap_err().kind,
                ErrorKind::NotFound
            );
            // Deleting can be undone: it returns to its place.
            let b = s.rules().await.unwrap().remove(1);
            s.delete_rule(b.id).await.unwrap();
            assert_eq!(names().await, "Ade");
            assert_eq!(s.save_rule(b.clone()).await.unwrap(), b);
            assert_eq!(names().await, "Abde");
            // What a newer version knows does not take the others down with it.
            s.write(Lane::Normal, Commit::Grouped, |w| {
                w.conn.execute(
                    "UPDATE rule SET content = replace(content, 'star', 'teleport') WHERE id = 2",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
            assert_eq!(names().await, "Ade");
        });
    }
}
