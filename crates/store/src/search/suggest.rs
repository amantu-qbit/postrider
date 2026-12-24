//! Completing what the user types into the search box.

use super::find::{Request, find};
use super::index::intact;
use super::plan::loose;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use crate::lists::thread_row;
use crate::text::one_line;
use crate::words::{fold, is_beginning, is_dense, sought};
use crate::work::Boxes;
use crate::{Expr, Phrase, Query, Store, Term};
use pr_types::api::Suggestion;
use pr_types::{Address, MailboxId, MailboxRole, Result, ThreadId, Timestamp};
use rusqlite::{Connection, params};
use std::collections::HashSet;

/// Queries that are kept.
const KEPT: i64 = 100;
/// Bytes. A longer one was pasted, and nobody will begin to type it again.
const MAX_QUERY: usize = 500;
/// Seconds. What was searched for on the way to something longer was not finished.
const UNFINISHED: Timestamp = 120;
/// How many of a kind there are at most if there are enough of others: queries, people, mailboxes,
/// conversations.
const SHARES: [usize; 4] = [3, 3, 2, 3];
/// More than this are never offered.
const MOST: usize = 50;
/// Conversations in which somebody is looked for who has written to the user.
const LOOKED_THROUGH: usize = 60;

impl Store {
    /// Offer this query again when the user begins to type something like it.
    ///
    /// The newest hundred are kept, each once. One that turns out to be the beginning of the next
    /// was only searched for because the user had not finished typing, and is replaced by it. One
    /// that says nothing or cannot be understood is no help the next time either.
    pub async fn remember_search(&self, query: &str) -> Result<()> {
        let query = one_line(query, usize::MAX);
        let folded = fold(&query);
        if folded.trim().is_empty() || query.len() > MAX_QUERY {
            return Ok(());
        }
        let now = self.now();
        let (meant, wrong) = Query::parse_at(&query, true, now);
        if wrong.is_some() || matches!(meant.expr(), Expr::All(all) if all.is_empty()) {
            return Ok(());
        }
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.conn
                .prepare_cached(
                    "DELETE FROM search_recent WHERE folded = ?1
                       OR at >= ?2 AND length(folded) < length(?1) AND folded = substr(?1, 1, length(folded))",
                )?
                .execute(params![folded, now - UNFINISHED])?;
            w.conn
                .prepare_cached("INSERT INTO search_recent(query, folded, at) VALUES(?1, ?2, ?3)")?
                .execute(params![query, folded, now])?;
            w.conn
                .prepare_cached(
                    "DELETE FROM search_recent
                     WHERE id <= (SELECT id FROM search_recent ORDER BY id DESC LIMIT 1 OFFSET ?1)",
                )?
                .execute([KEPT])?;
            Ok(())
        })
        .await
    }

    /// Do not offer this query again. `None`: none of those that are kept.
    pub async fn forget_search(&self, query: Option<&str>) -> Result<()> {
        let folded = query.map(|q| fold(&one_line(q, usize::MAX)));
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            match folded {
                Some(f) => w
                    .conn
                    .execute("DELETE FROM search_recent WHERE folded = ?1", [f])?,
                None => w.conn.execute("DELETE FROM search_recent", [])?,
            };
            Ok(())
        })
        .await
    }

    /// What fits the text typed so far: recent queries, people, mailboxes, and conversations with
    /// these words in their subject. Without a text, the latest queries. Operators are not offered
    /// here, and behind one only queries are.
    pub async fn suggest(&self, text: &str, limit: u32) -> Result<Vec<Suggestion>> {
        let limit = (limit as usize).min(MOST);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let text = one_line(text, MAX_QUERY);
        let (query, _) = Query::parse_at(&text, true, self.now());
        let Some(words) = only_words(query.expr()).filter(|w| !w.is_empty()) else {
            return self
                .read(Lane::Urgent, move |c| recent(c, &text, limit))
                .await;
        };
        // Without quotation marks, which names do not have.
        let plain = words
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let subject = words.into_iter().cloned().map(Term::Subject);
        let subject = Query::of(Expr::All(subject.map(Expr::Is).collect()), true);

        let people = self.suggest_senders(&plain, limit as u32).await?;
        let people = people
            .into_iter()
            .map(|address| Suggestion::Contact { address });
        let people = people.collect();
        self.ask(Lane::Urgent, move |c| {
            let last = sought(&plain, false).words.pop().unwrap_or_default();
            let threads = if is_beginning(&last) {
                let Some(found) = intact(threads(c, &subject, limit))? else {
                    return Ok(None);
                };
                found
            } else {
                Vec::new()
            };
            let (recent, boxes) = (recent(c, &text, limit)?, mailboxes(c, &plain, limit)?);
            Ok(Some((recent, boxes, threads)))
        })
        .await
        .map(|(recent, boxes, threads)| share([recent, people, boxes, threads], limit))
    }

    /// For a search: people by the beginning of any part of name or address. First those the user
    /// knows, as in an address field, and then whoever has written to them, the latest first. They
    /// are no contacts, but they are looked for. While nothing or next to nothing has been typed,
    /// they are taken from the latest conversations in the inbox.
    pub async fn suggest_senders(&self, text: &str, limit: u32) -> Result<Vec<Address>> {
        let limit = (limit as usize).min(MOST);
        let known = self.suggest_people(text, limit as u32).await?;
        let mut all: Vec<_> = known
            .into_iter()
            .map(|c| Address {
                name: Some(c.name).filter(|n| !n.is_empty()),
                email: c.email,
            })
            .collect();
        let typed = fold(&one_line(text, MAX_QUERY));
        if all.len() < limit {
            let others = self
                .ask(Lane::Urgent, move |c| intact(senders(c, &typed, limit)))
                .await?;
            let is_new = |a: &Address| all.iter().all(|k| !k.email.eq_ignore_ascii_case(&a.email));
            let others: Vec<_> = others.into_iter().filter(is_new).collect();
            all.extend(others);
            all.truncate(limit);
        }
        Ok(all)
    }
}

/// Who has written to the user. `typed`: folded.
fn senders(c: &Connection, typed: &str, limit: usize) -> Res<Vec<Address>> {
    let (threads, boxes) = if typed.split_whitespace().any(is_beginning) {
        let request = Request {
            query: &Query::of(Expr::Is(Term::From(typed.to_owned())), true),
            account: None,
            also: &[],
            up_to: i64::MAX,
            most: LOOKED_THROUGH,
            careful: false,
        };
        let (found, boxes) = find(c, &request)?;
        (
            found
                .hits
                .into_iter()
                .map(|hit| i64::from(hit.thread))
                .collect(),
            boxes,
        )
    } else {
        let boxes = Boxes::load(c)?;
        (latest(c, &boxes)?, boxes)
    };
    let mut s = c.prepare_cached(
        "SELECT account_id, from_name, from_email FROM message
         WHERE thread_id = ?1 AND gone_at IS NULL ORDER BY date DESC, id DESC",
    )?;
    let mut out: Vec<Address> = Vec::new();
    for thread in threads {
        let mut rows = s.query([thread])?;
        while let Some(r) = rows.next()? {
            let (account, name, email): (i64, Option<String>, String) =
                (r.get(0)?, r.get(1)?, r.get(2)?);
            // Others write in this conversation as well.
            let whole = fold(&format!("{} {email}", name.as_deref().unwrap_or_default()));
            let fits =
                |w: &str| begins_word(&whole, w) || w.starts_with(is_dense) && whole.contains(w);
            let is_known = out.iter().any(|a| a.email.eq_ignore_ascii_case(&email));
            if is_known
                || boxes.account(account).is_some_and(|a| a.is_own(&email))
                || !typed.split_whitespace().all(fits)
            {
                continue;
            }
            out.push(Address { name, email });
        }
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// The latest conversations in the inboxes.
fn latest(c: &Connection, boxes: &Boxes) -> Res<Vec<i64>> {
    let mut s = c.prepare_cached(
        "SELECT date, thread_id FROM thread_mailbox WHERE mailbox_id = ?1 ORDER BY date DESC, thread_id DESC LIMIT ?2",
    )?;
    let mut all: Vec<(i64, i64)> = Vec::new();
    for account in boxes.account_ids().filter(|a| boxes.covers(None, *a)) {
        let Some(inbox) = boxes
            .account(account)
            .and_then(|a| a.role(MailboxRole::Inbox))
        else {
            continue;
        };
        let mut rows = s.query(params![inbox, LOOKED_THROUGH as i64])?;
        while let Some(r) = rows.next()? {
            all.push((r.get(0)?, r.get(1)?));
        }
    }
    all.sort_unstable_by(|a, b| b.cmp(a));
    all.truncate(LOOKED_THROUGH);
    Ok(all.into_iter().map(|(_, thread)| thread).collect())
}

/// Gives every kind its share, and what is left to those that have more.
fn share(all: [Vec<Suggestion>; 4], limit: usize) -> Vec<Suggestion> {
    let mut left = limit;
    let mut taken = [0; 4];
    for round in [SHARES, [limit; 4]] {
        for ((taken, list), most) in taken.iter_mut().zip(&all).zip(round) {
            let more = most.min(list.len()).saturating_sub(*taken).min(left);
            *taken += more;
            left -= more;
        }
    }
    all.into_iter()
        .zip(taken)
        .flat_map(|(list, n)| list.into_iter().take(n))
        .collect()
}

/// The words, if they are all that is asked for.
fn only_words(e: &Expr) -> Option<Vec<&Phrase>> {
    match e {
        Expr::All(list) => {
            let list = list.iter().map(only_words).collect::<Option<Vec<_>>>()?;
            Some(list.into_iter().flatten().collect())
        }
        Expr::Is(Term::Anywhere(p)) => Some(vec![p]),
        _ => None,
    }
}

/// Recent queries that begin with this text, or have a word that does. The latest first.
fn recent(c: &Connection, text: &str, limit: usize) -> Res<Vec<Suggestion>> {
    let typed = fold(text);
    let mut s = c.prepare_cached("SELECT query, folded FROM search_recent ORDER BY id DESC")?;
    let mut rows = s.query([])?;
    let (mut whole, mut parts) = (Vec::new(), Vec::new());
    while let Some(r) = rows.next()? {
        let (query, folded): (String, String) = (r.get(0)?, r.get(1)?);
        // What is there already does not have to be completed.
        if folded == typed {
            continue;
        }
        if folded.starts_with(&typed) {
            whole.push(Suggestion::Recent { query });
        } else if begins_word(&folded, &typed) {
            parts.push(Suggestion::Recent { query });
        }
    }
    whole.extend(parts);
    whole.truncate(limit);
    Ok(whole)
}

/// Whether a word of `text` begins with what was typed.
fn begins_word(text: &str, typed: &str) -> bool {
    text.match_indices(typed).any(|(at, _)| {
        let before = text.get(..at).and_then(|t| t.chars().next_back());
        before.is_none_or(|c| !c.is_alphanumeric())
    })
}

/// Mailboxes of the user's own with such a name.
fn mailboxes(c: &Connection, text: &str, limit: usize) -> Res<Vec<Suggestion>> {
    let typed = loose(text);
    let mut s = c.prepare_cached(
        "SELECT m.id, m.path FROM mailbox m JOIN account a ON a.id = m.account_id
         WHERE m.gone = 0 AND m.hidden = 0 AND m.selectable = 1 AND m.role IS NULL AND a.enabled = 1
         ORDER BY a.position, a.id, m.position, m.id",
    )?;
    let mut rows = s.query([])?;
    let mut found = Vec::new();
    while let Some(r) = rows.next()? {
        let path: Vec<String> = serde_json::from_str(r.get_ref(1)?.as_str().unwrap_or_default())?;
        let name = path.join("/");
        let own = path.last().map(|n| loose(n)).unwrap_or_default();
        let rank = match own.starts_with(&typed) {
            true => 0,
            false if begins_word(&loose(&name), &typed) => 1,
            false => continue,
        };
        found.push((
            rank,
            Suggestion::Label {
                mailbox_id: MailboxId(r.get(0)?),
                name,
            },
        ));
    }
    found.sort_by_key(|(rank, _)| *rank);
    // A label of the same name in another account is found by the same query.
    let mut seen = HashSet::new();
    let mut found: Vec<_> = found.into_iter().map(|(_, s)| s).collect();
    found.retain(|s| matches!(s, Suggestion::Label { name, .. } if seen.insert(fold(name))));
    found.truncate(limit);
    Ok(found)
}

/// The newest conversations with these words in a subject.
fn threads(c: &Connection, subject: &Query, limit: usize) -> Res<Vec<Suggestion>> {
    let request = Request {
        query: subject,
        account: None,
        also: &[],
        up_to: i64::MAX,
        most: limit,
        careful: false,
    };
    let (found, boxes) = find(c, &request)?;
    let mut out = Vec::new();
    for hit in found.hits {
        let date = i64::from(hit.date);
        let Some(row) = thread_row(c, &boxes, i64::from(hit.thread), 0, date)? else {
            continue;
        };
        let others = row.people.iter().find(|p| p.name != "me");
        out.push(Suggestion::Thread {
            thread_id: ThreadId(row.id.0),
            subject: row.subject,
            from: others
                .or(row.people.first())
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            date,
        });
    }
    Ok(out)
}
