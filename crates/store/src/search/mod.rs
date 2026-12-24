//! Finding messages.
//!
//! * [`reading`] says by which words a message is found, [`index`] keeps them and [`facts`] what
//!   else is asked for, both in the transaction that changes the message.
//! * [`plan`] prepares a query, [`find`] evaluates it: for all messages, or for some of them.
//! * [`suggest`] completes what the user types.
//!
//! What matches is always a single message: `from:anna report` does not find a conversation in
//! which Anna wrote and somebody else mentioned a report. A copy in another folder is a message of
//! its own, so `in:sent in:inbox` finds nothing where every folder has its own copy. Lists show the
//! conversations of the messages that were found.
//!
//! Finding means the same everywhere, except that a search leaves out Trash and Junk unless the
//! query names them. [`Store::matching`] is asked about messages that somebody has picked already.

mod check;
mod facts;
mod find;
mod html;
mod index;
mod plan;
mod reading;
mod suggest;
#[cfg(test)]
mod tests;

pub(crate) use check::{check_facts, check_words, is_table, look_again};
pub(crate) use index::{TABLES, settle, watch};

use crate::db::{Commit, Lane};
use crate::fault::{Res, damaged};
use crate::lists::{MAX_PAGE, coverage, thread_row};
use crate::work::clamp;
use crate::{Query, Store};
use find::{Request, find, judge};
use index::intact;
use pr_types::api::{Coverage, ListReq, ThreadPage, View};
use pr_types::{AccountId, Error, MessageId, Result, Timestamp};
use rusqlite::Connection;
use std::sync::Arc;

/// Which messages a filter matches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matches {
    /// These.
    pub matching: Vec<MessageId>,
    /// These cannot be judged without their text, which is not here yet.
    pub text_needed: Vec<MessageId>,
}

impl Store {
    /// A page of [`View::Search`]. `also` are messages that a server found for this query; those that
    /// the index did not find appear as if it had.
    ///
    /// They still have to meet every condition that is not about words, so one that was deleted since
    /// is not shown. As long as the index is being made, which happens after an update, the page is
    /// `Partial`; see [`Store::catch_up`].
    ///
    /// The last word may go on, because the user may still be typing it, but not with `req.preview`,
    /// which shows what a filter will do. Nothing is remembered here in either case; see
    /// [`Store::remember_search`].
    pub async fn search(&self, req: ListReq, also: Vec<MessageId>) -> Result<ThreadPage> {
        let now = self.now();
        self.ask(Lane::Urgent, move |c| page(c, &req, &also, now))
            .await
    }

    /// Which of these messages match, in the same order. It does not matter where they are, unless
    /// the query says so: one in Trash matches as well.
    ///
    /// A message whose text is not here is judged by what is known of it. Only if the text could
    /// change the answer it is among those that need it.
    ///
    /// This is for filters, which nobody watches. If the query names a mailbox that does not exist, for
    /// example because it was renamed, the answer is `Invalid` and says which one: otherwise `-label:work`
    /// would suddenly mean everything. If only some accounts have it, a negated name says nothing about
    /// the mail of the others. Asked about no messages at all, it still says whether everything exists.
    pub async fn matching(&self, query: &Query, ids: Vec<MessageId>) -> Result<Matches> {
        let mut all = self.matching_each(vec![query.clone()], ids).await?;
        all.pop().unwrap_or_else(|| Ok(Matches::default()))
    }

    /// [`matching`](Self::matching) for several queries at once, with an answer for each. All of
    /// them see the messages in the same state.
    pub async fn matching_each(
        &self,
        queries: Vec<Query>,
        ids: Vec<MessageId>,
    ) -> Result<Vec<Result<Matches>>> {
        self.judge(queries, ids, true).await
    }

    /// [`matching`](Self::matching) for messages that a server has found for what the user is looking
    /// for. As in [`search`](Self::search), a mailbox that does not exist is one without mail.
    pub async fn matching_search(&self, query: &Query, ids: Vec<MessageId>) -> Result<Matches> {
        let mut all = self.judge(vec![query.clone()], ids, false).await?;
        all.pop().unwrap_or_else(|| Ok(Matches::default()))
    }

    async fn judge(
        &self,
        queries: Vec<Query>,
        ids: Vec<MessageId>,
        careful: bool,
    ) -> Result<Vec<Result<Matches>>> {
        self.ask(Lane::Normal, move |c| {
            let mut out = vec![Ok(Matches::default()); queries.len()];
            let mut rest = ids.as_slice();
            loop {
                // So that only a small part of the index has to be in memory at a time.
                let (some, later) = rest.split_at(rest.len().min(1000));
                let Some(answers) = intact(judge(c, &queries, some, careful))? else {
                    return Ok(None);
                };
                for (all, more) in out.iter_mut().zip(answers) {
                    match (all, more) {
                        (Ok(all), Ok(more)) => {
                            all.matching.extend(more.matching);
                            all.text_needed.extend(more.text_needed);
                        }
                        (all, Err(e)) => *all = Err(e),
                        (Err(_), _) => {}
                    }
                }
                if later.is_empty() {
                    return Ok(Some(out));
                }
                rest = later;
            }
        })
        .await
    }

    /// The conversations in which a search finds messages up to this one, newest first.
    pub(crate) async fn threads_found(
        &self,
        query: &str,
        account: Option<AccountId>,
        up_to: i64,
    ) -> Result<Vec<i64>> {
        let (query, _) = Query::parse_at(query, true, self.now());
        let found = self.read(Lane::Normal, move |c| {
            let request = Request {
                query: &query,
                account: account.map(|a| a.0),
                also: &[],
                up_to,
                most: usize::MAX,
                careful: false,
            };
            Ok(intact(find(c, &request))?.map(|(found, _)| found.hits))
        });
        let Some(hits) = found.await? else {
            self.reset_index().await?;
            // Better nothing than only a part of what the user has seen.
            return Err(Error::storage(
                "The search index was damaged and is being made again. Try again in a few minutes",
            ));
        };
        Ok(hits.iter().map(|h| i64::from(h.thread)).collect())
    }

    /// Read something that depends on the index. `f` says `None` if that is damaged. Then it is
    /// emptied, to be filled again in the background, and the answer is what can be known without.
    async fn ask<T, F>(&self, lane: Lane, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: Fn(&Connection) -> Res<Option<T>> + Send + Sync + 'static,
    {
        let f = Arc::new(f);
        let again = f.clone();
        if let Some(answer) = self.read(lane, move |c| f(c)).await? {
            return Ok(answer);
        }
        self.reset_index().await?;
        self.read(lane, move |c| Ok(again(c)?.ok_or_else(damaged)?))
            .await
    }

    /// Begin to make the index anew.
    pub(crate) async fn reset_index(&self) -> Result<()> {
        tracing::warn!("the search index is damaged and will be made again");
        self.write(Lane::Urgent, Commit::Alone, |w| index::reset(w.conn))
            .await
    }

    /// Index some of the messages that the index does not know yet. Returns whether there were any.
    pub(crate) async fn fill_index(&self) -> Result<bool> {
        if self.read(Lane::Normal, index::left).await? <= 0 {
            return Ok(false);
        }
        self.write(Lane::Normal, Commit::Alone, |w| index::fill(w.conn))
            .await
    }

    /// See [`index::merge`].
    pub(crate) async fn merge_index(&self) -> Result<bool> {
        self.write(Lane::Normal, Commit::Alone, |w| index::merge(w.conn))
            .await
    }
}

fn page(
    c: &Connection,
    req: &ListReq,
    also: &[MessageId],
    now: Timestamp,
) -> Res<Option<ThreadPage>> {
    let View::Search { query, account_id } = &req.view else {
        return Err(Error::invalid("This is not a search").into());
    };
    // Who writes a filter wants to see what it will find, and filters have whole words.
    let (query, error) = Query::parse_at(query, !req.preview, now);
    let limit = req.limit.min(MAX_PAGE) as usize;
    let offset = req.offset as usize;
    let request = Request {
        query: &query,
        account: account_id.map(|a| a.0),
        also,
        up_to: i64::MAX,
        most: if limit == 0 {
            0
        } else {
            offset.saturating_add(limit)
        },
        careful: req.preview,
    };
    let Some((found, boxes)) = intact(find(c, &request))? else {
        return Ok(None);
    };
    let up_to = c
        .prepare_cached("SELECT ifnull(max(id), 0) FROM message")?
        .query_row([], |r| r.get(0))?;
    let is_complete = index::left(c)? <= 0 && coverage(c, &boxes, &req.view)?.is_complete();
    let mut page = ThreadPage {
        total: clamp(i64::try_from(found.total).unwrap_or(i64::MAX)),
        unread: clamp(i64::try_from(found.unread).unwrap_or(i64::MAX)),
        items: Vec::with_capacity(limit.min(found.hits.len())),
        coverage: if is_complete {
            Coverage::Complete
        } else {
            Coverage::Partial
        },
        up_to: MessageId(up_to),
        query_error: error.map(|e| e.message).or(found.unknown),
    };
    for hit in found.hits.iter().skip(offset).take(limit) {
        let date = i64::from(hit.date);
        if let Some(mut row) =
            thread_row(c, &boxes, i64::from(hit.thread), i64::from(hit.bin), date)?
        {
            row.date = date;
            page.items.push(row);
        }
    }
    Ok(Some(page))
}
