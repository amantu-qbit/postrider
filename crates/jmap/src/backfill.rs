//! Reading the mail that was there before.
//!
//! Pages are asked for from the newest message to the oldest. Mail arrives and disappears while
//! this goes on, so a page does not begin at a number but behind the last message of the one
//! before (`anchor`), among those received up to the second of that message. Several pages are
//! under way at once; each one repeats the first message of the next, and if the next one begins
//! with another, the list has moved in between and everything after that point is asked for again.
//!
//! Each page also says what is *not* there: whatever the store has from the time it covers and is
//! not on it has been deleted. Many messages can have the same time of arrival, so that is said
//! about a second only when the page after it is reached.
//!
//! Servers may list fewer messages than they are asked for (RFC 8620, 5.5). So a short page is not
//! the end; an empty one is, if it was asked for right behind the last message.

use crate::dates::now;
use crate::email::Email;
use crate::errors::MethodError;
use crate::fetch::{Detail, Emails, PAGE, introduce_labels};
use crate::provider::JmapProvider;
use crate::session::Session;
use crate::state::{Pass, Place, State, Task};
use crate::sync::{COMBINE, QueryResult, check_cancelled, count, newest_first};
use crate::wire::Request;
use futures_util::StreamExt;
use futures_util::stream::FuturesOrdered;
use pr_types::{
    BackfillReport, Error, Priority, RemoteChange, Result, SyncBatch, SyncContext, SyncScope,
    Timestamp,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// No page is begun later than this. The rest is for the next call.
const TURN: Duration = Duration::from_millis(500);
/// Pages under way at once.
const AHEAD: usize = 3;
/// Messages per page where only the ids matter.
const IDS: usize = 1000;
/// Ids of one second that are listed at once.
const SECOND: usize = 5000;
/// A pass that comes across more messages without a time than this says no longer what is not
/// there.
const MAX_UNDATED: usize = 200;
/// For a second that has to be read in one go, see [`Restart`].
const LONGEST_TURN: Duration = Duration::from_secs(60);
/// How often one second is begun again before the server is blamed.
const MAX_RESTARTS: usize = 5;

/// What all pages that are under way have in common.
struct Reading {
    session: Arc<Session>,
    /// From which the next sync starts.
    state: String,
    detail: Detail,
    filter: Value,
    /// The message behind which they begin.
    anchor: Option<String>,
    /// Finds all messages received in the same second as the anchor.
    second: Option<Value>,
    size: usize,
    with_total: bool,
}

struct Page {
    /// One more than the page has, if there are more.
    ids: Vec<String>,
    emails: HashMap<String, Email>,
    /// Listed, and deleted before they could be described.
    gone: HashSet<String>,
    /// Messages that are left to the next sync, see [`crate::fleeting`].
    newer: HashSet<String>,
    total: Option<u64>,
    second: Option<Second>,
}

/// Which messages there are in the second in which a pass was interrupted.
#[derive(Debug)]
enum Second {
    /// All, or at least those up to the anchor. The others are on the pages.
    Known(Vec<String>),
    Unknown,
}

enum NoPage {
    /// The message is not there any more, or the server does not know anchors at all.
    AnchorLost(Error),
    Failed(Error),
}

impl From<Error> for NoPage {
    fn from(e: Error) -> Self {
        Self::Failed(e)
    }
}
impl From<MethodError> for NoPage {
    fn from(e: MethodError) -> Self {
        if e.is("anchorNotFound") || e.is("invalidArguments") {
            Self::AnchorLost(e.into())
        } else {
            Self::Failed(e.into())
        }
    }
}

/// A pass that is being read.
struct Reader {
    task: Task,
    /// Where it ends, inclusive.
    end: Option<Timestamp>,
    /// The last message that was looked at.
    place: Option<Place>,
    /// Everything received from here on has been dealt with, exclusive.
    from: Timestamp,
    /// Messages that are there and were received before that.
    present: Vec<(Timestamp, String)>,
    /// See [`Pass::undated`].
    undated: Vec<String>,
    /// The most messages that were on one page.
    longest: usize,
    /// How many the server lists at once, if that is less than it was asked for.
    limit: Option<usize>,
}

impl Reader {
    fn new(pass: &Pass, end: Option<Timestamp>) -> Self {
        Self {
            task: pass.task.clone(),
            end,
            place: pass.at.clone(),
            from: pass.covered_from().unwrap_or(i64::MAX),
            present: Vec::new(),
            undated: pass.undated.clone(),
            longest: 0,
            limit: None,
        }
    }

    /// Whether there is certainly nothing behind a page that has less than was asked for. If there
    /// may be, that is taken for the limit of the server.
    fn is_last(&mut self, page: &Page) -> bool {
        let len = page.ids.len();
        if len < self.longest || page.total == Some(len as u64) {
            return true;
        }
        self.limit = Some(len);
        false
    }

    /// Whether this pass sees all mail, so that what it does not see is not there.
    fn makes_claims(&self) -> bool {
        !matches!(self.task, Task::Fill(_)) && self.undated.len() <= MAX_UNDATED
    }

    /// The second of the last message.
    fn second(&self) -> Option<Timestamp> {
        self.place.as_ref().map(|p| p.received_at)
    }

    /// The message that marked the place is of no use, so its second has to be read again. Returns
    /// whether there was one.
    fn anchor_lost(&mut self) -> bool {
        let Some(place) = self.place.as_mut().filter(|p| p.id.is_some()) else {
            return false;
        };
        place.id = None;
        self.from = place.received_at.saturating_add(1);
        self.present.clear();
        true
    }

    /// Which messages of the current second there are, for a pass that was interrupted in it.
    fn learn_second(&mut self, second: Second) {
        let time = self.from.saturating_sub(1);
        match second {
            Second::Known(ids) => self.present.extend(ids.into_iter().map(|id| (time, id))),
            // Nothing can be said about it.
            Second::Unknown => self.from = time,
        }
    }

    /// Takes the messages of a page in their order and moves on behind the last one. `gone` are
    /// those of which the server says that they do not exist any more.
    fn take(
        &mut self,
        ids: &[String],
        emails: &mut HashMap<String, Email>,
        gone: &HashSet<String>,
    ) -> Result<Vec<Email>> {
        let mut received_at = self.second().unwrap_or(i64::MAX);
        let mut taken = Vec::with_capacity(ids.len());
        for id in ids {
            let mut email = emails.remove(id);
            let is_there = email
                .as_ref()
                .map_or(!gone.contains(id), |e| !e.keywords.deleted);
            let time = email.as_mut().map(|e| {
                let time = e.received_at;
                // It has to be shown somewhere.
                e.received_at.get_or_insert_with(|| received_at.min(now()));
                time
            });
            match time.flatten() {
                Some(time) if time > received_at => {
                    // Going on would leave out mail, or take it for deleted.
                    return Err(Error::protocol(
                        "The mail server does not sort messages by the time they were received",
                    ));
                }
                Some(time) => {
                    received_at = time;
                    if is_there {
                        self.present.push((time, id.clone()));
                    }
                }
                None if is_there
                    && self.undated.len() <= MAX_UNDATED
                    && !self.undated.contains(id) =>
                {
                    self.undated.push(id.clone());
                }
                None => {}
            }
            taken.extend(email);
        }
        if let Some(last) = ids.last() {
            self.place = Some(Place {
                received_at,
                id: Some(last.clone()),
            });
        }
        Ok(taken)
    }

    /// What is not there any more, as far as that can be said by now: of the second of the last
    /// message there may be more.
    fn claim(&mut self) -> Option<RemoteChange> {
        let from = self.second()?.saturating_add(1);
        if from >= self.from {
            return None;
        }
        let (present, left) = std::mem::take(&mut self.present)
            .into_iter()
            .partition(|(t, _)| *t >= from);
        self.present = left;
        let until = std::mem::replace(&mut self.from, from);
        self.retain(from, until, present)
    }

    /// The same when there are no more messages.
    fn last_claim(&mut self) -> Option<RemoteChange> {
        let from = self.end.unwrap_or(i64::MIN);
        let present = std::mem::take(&mut self.present);
        if from < self.from {
            self.retain(from, self.from, present)
        } else {
            None
        }
    }

    fn retain(
        &self,
        from: Timestamp,
        until: Timestamp,
        present: Vec<(Timestamp, String)>,
    ) -> Option<RemoteChange> {
        let present = present
            .into_iter()
            .map(|(_, id)| id)
            .chain(self.undated.iter().cloned());
        self.makes_claims().then(|| RemoteChange::RetainIds {
            from,
            until,
            present: present.collect(),
        })
    }
}

/// A second that is read from its beginning by numbers, because there is no message in it that could
/// mark the place. That has to happen in one go.
#[derive(Default)]
struct Restart {
    second: Option<Timestamp>,
    times: usize,
}

impl Restart {
    fn is_in(&self, second: Option<Timestamp>) -> bool {
        second.is_some() && self.second == second
    }

    /// Returns whether it is worth trying.
    fn again(&mut self, second: Option<Timestamp>) -> bool {
        self.times = if self.is_in(second) {
            self.times.saturating_add(1)
        } else {
            1
        };
        self.second = second;
        self.times <= MAX_RESTARTS
    }
}

impl JmapProvider {
    pub(crate) async fn backfill_account(
        &self,
        scope: &SyncScope,
        ctx: &dyn SyncContext,
    ) -> Result<BackfillReport> {
        if ctx.state().is_none() {
            let first = self.first_sync(scope, ctx).await?;
            return Ok(BackfillReport {
                added: first.added,
                done: false,
            });
        }
        let began = Instant::now();
        loop {
            // It goes on behind the last page that has come through.
            let stored = ctx
                .state()
                .ok_or_else(|| Error::cancelled("The sync has to begin again"))?;
            let result = self.go_on(&stored, scope, ctx).await;
            if !self.stamina.is_worth_another_try(&result, began) {
                return result;
            }
            check_cancelled(ctx)?;
        }
    }

    async fn go_on(
        &self,
        stored: &pr_types::SyncState,
        scope: &SyncScope,
        ctx: &dyn SyncContext,
    ) -> Result<BackfillReport> {
        let began = Instant::now();
        let session = self.client.session().await?;
        let mut state = State::read(stored, &session.account)?;
        let before = state.clone();
        // Mailboxes that are new to us are the business of `sync`, which knows since when they exist.
        state.adjust(scope, now(), self.told.get().as_deref());
        state.reach(ctx.oldest_wanted());
        let mut report = BackfillReport::default();
        if state.passes.is_empty() && state != before {
            ctx.commit(SyncBatch {
                changes: Vec::new(),
                state: Some(state.write()?),
            })
            .await?;
        }
        while let Some(pass) = state.passes.first().cloned() {
            let finished = self
                .read_pass(&session, &pass, &mut state, ctx, began, &mut report)
                .await?;
            if !finished || began.elapsed() >= TURN {
                break;
            }
        }
        report.done = state.passes.is_empty();
        Ok(report)
    }

    /// Goes on with the first pass of `state` until the time is up. Returns whether it is finished.
    async fn read_pass(
        &self,
        session: &Arc<Session>,
        pass: &Pass,
        state: &mut State,
        ctx: &dyn SyncContext,
        began: Instant,
        report: &mut BackfillReport,
    ) -> Result<bool> {
        let mut reader = Reader::new(pass, state.end_of(pass));
        // Set where an interrupted pass goes on. Later in the same call, `reader` knows.
        let mut interrupted = true;
        let mut restart = Restart::default();
        loop {
            let reading = Arc::new(reading(
                session,
                pass,
                state,
                &reader,
                interrupted,
                self.stamina.part_of(PAGE),
            ));
            interrupted = false;
            let ahead = if self.stamina.is_good() { AHEAD } else { 1 };
            let mut pages: FuturesOrdered<_> =
                (0..ahead).map(|n| self.page(reading.clone(), n)).collect();
            let mut asked = ahead;
            // The message with which the next page has to begin.
            let mut expected: Option<Option<String>> = None;
            let mut next = pages.next().await;
            while let Some(page) = next {
                check_cancelled(ctx)?;
                let again =
                    || Error::protocol("The mail server lists the same messages again and again");
                let page = page.and_then(|page| {
                    let begins_too_early = reading
                        .anchor
                        .as_ref()
                        .is_some_and(|anchor| page.ids.contains(anchor));
                    if begins_too_early {
                        Err(NoPage::AnchorLost(again()))
                    } else {
                        Ok(page)
                    }
                });
                let mut page = match page {
                    Ok(page) => page,
                    Err(NoPage::AnchorLost(e)) => {
                        if expected.is_none() {
                            if !reader.anchor_lost() {
                                return Err(e);
                            }
                            if !restart.again(reader.second()) {
                                return Err(again());
                            }
                        }
                        break;
                    }
                    Err(NoPage::Failed(e)) => return Err(e),
                };
                if expected.is_some_and(|expected| page.ids.first() != expected.as_ref()) {
                    tracing::debug!("the list has moved, reading on from the last message");
                    break;
                }
                let is_short = !page.ids.is_empty() && page.ids.len() <= reading.size;
                let is_cut = is_short && !reader.is_last(&page);
                reader.longest = reader.longest.max(page.ids.len());
                expected = Some(page.ids.get(reading.size).cloned());
                if let Some(second) = page.second.take() {
                    reader.learn_second(second);
                }
                if page.ids.is_empty() {
                    let changes = reader.last_claim().into_iter().collect();
                    state.passes.remove(0);
                    ctx.commit(SyncBatch {
                        changes,
                        state: Some(state.write()?),
                    })
                    .await?;
                    return Ok(true);
                }
                let changes = follow(&mut reader, page, reading.size, state, report)?;
                let (done, total) = progress(state);
                ctx.progress(done, total);
                let batch = SyncBatch {
                    changes,
                    state: Some(state.write()?),
                };
                if is_cut {
                    // The pages that are under way begin somewhere further on.
                    ctx.commit(batch).await?;
                    break;
                }
                let turn = if restart.is_in(reader.second()) {
                    LONGEST_TURN
                } else {
                    TURN
                };
                if began.elapsed() < turn {
                    pages.push_back(self.page(reading.clone(), asked));
                    asked = asked.saturating_add(1);
                }
                // The next page is under way while this one is being written.
                let (committed, page) = futures_util::join!(ctx.commit(batch), pages.next());
                committed?;
                next = page;
            }
            if restart.is_in(reader.second()) {
                if began.elapsed() >= LONGEST_TURN {
                    return Err(Error::protocol(
                        "The mail server lists too many messages with the same time",
                    ));
                }
            } else if began.elapsed() >= TURN {
                return Ok(false);
            }
        }
    }

    async fn page(&self, reading: Arc<Reading>, number: usize) -> Result<Page, NoPage> {
        let session = &reading.session;
        let offset = number.saturating_mul(reading.size);
        let mut query = json!({
            "filter": reading.filter,
            "sort": newest_first(),
            "limit": reading.size.saturating_add(1),
        });
        if let Value::Object(members) = &mut query {
            match &reading.anchor {
                Some(id) => {
                    members.insert("anchor".into(), id.clone().into());
                    members.insert("anchorOffset".into(), offset.saturating_add(1).into());
                }
                None => {
                    members.insert("position".into(), offset.into());
                }
            }
            if reading.with_total && number == 0 {
                members.insert("calculateTotal".into(), true.into());
            }
        }
        let second = reading
            .second
            .as_ref()
            .filter(|_| number == 0)
            .map(of_second);
        if session.limits.calls >= COMBINE {
            let mut request = Request::new(session.clone());
            let found = request.call("Email/query", query.clone());
            let described = reading
                .detail
                .of_result(&mut request, found, "Email/query", "/ids");
            let of_second = second
                .clone()
                .map(|query| request.call("Email/query", query));
            match self.client.send(&request, Priority::Background).await {
                Ok(reply) => {
                    let result: QueryResult = reply.get(found, "Email/query")?;
                    let of_second = of_second.map(|call| reply.get(call, "Email/query"));
                    let came = Emails::read_or_none(&reply, described);
                    let emails = self
                        .fetch_rest(came, &result.ids.0, reading.detail, Priority::Background)
                        .await?;
                    return self.finish_page(&reading, result, emails, of_second).await;
                }
                Err(f) if f.smaller_may_work => {
                    tracing::debug!(error = %f.error, "reading a page in smaller steps")
                }
                Err(f) => return Err(f.error.into()),
            }
        }
        let result: QueryResult = self.ask(session, "Email/query", query).await??;
        let of_second = match second {
            Some(query) => Some(self.ask(session, "Email/query", query).await?),
            None => None,
        };
        let emails = self
            .fetch_emails(&result.ids.0, reading.detail, Priority::Background)
            .await?;
        self.finish_page(&reading, result, emails, of_second).await
    }

    async fn finish_page(
        &self,
        reading: &Reading,
        found: QueryResult,
        emails: Emails,
        second: Option<Result<QueryResult, MethodError>>,
    ) -> Result<Page, NoPage> {
        let newer = match reading.detail {
            Detail::Full => {
                self.newer_than(
                    &reading.session,
                    &reading.state,
                    &emails.states,
                    Priority::Background,
                )
                .await?
            }
            // Nothing new gets into the store this way.
            _ => HashSet::new(),
        };
        Ok(Page {
            ids: found.ids.0,
            total: found.total,
            emails: emails
                .found
                .into_iter()
                .map(|e| (e.id.clone(), e))
                .collect(),
            gone: emails.not_found,
            newer,
            second: match reading.second.as_ref().zip(second) {
                Some((filter, first)) => {
                    let (query, anchor) = (of_second(filter), reading.anchor.as_deref());
                    let all = self
                        .whole_list(&reading.session, &query, first, anchor)
                        .await?;
                    Some(all.map_or(Second::Unknown, Second::Known))
                }
                None => None,
            },
        })
    }
}

/// Asks for the list of a second.
fn of_second(filter: &Value) -> Value {
    json!({ "filter": filter, "sort": newest_first(), "limit": SECOND, "calculateTotal": true })
}

fn reading(
    session: &Arc<Session>,
    pass: &Pass,
    state: &State,
    reader: &Reader,
    interrupted: bool,
    full_page: usize,
) -> Reading {
    let place = reader.place.as_ref();
    let light = pass.task == Task::Check;
    let second = place
        .filter(|p| interrupted && p.id.is_some() && reader.makes_claims())
        .map(|p| {
            let mut filter = state.filter(&pass.task, Some(p), Some(p.received_at));
            // As in `Reader::take`, what is being deleted is not there.
            if let Value::Object(conditions) = &mut filter {
                conditions.insert("notKeyword".into(), "$deleted".into());
            }
            filter
        });
    Reading {
        session: session.clone(),
        state: state.email.clone(),
        detail: if light { Detail::Date } else { Detail::Full },
        filter: state.filter(&pass.task, place, reader.end),
        anchor: place.and_then(|p| p.id.clone()),
        second,
        // Each page has one more.
        size: session
            .limits
            .objects_in_get
            .min(reader.limit.unwrap_or(usize::MAX))
            .saturating_sub(1)
            .clamp(1, if light { IDS } else { full_page }),
        with_total: pass.total.is_none(),
    }
}

/// Turns a page into changes and moves the first pass of `state` behind it.
fn follow(
    reader: &mut Reader,
    mut page: Page,
    size: usize,
    state: &mut State,
    report: &mut BackfillReport,
) -> Result<Vec<RemoteChange>> {
    let own = page.ids.get(..size).unwrap_or(&page.ids);
    // Messages the server has listed without describing them.
    let left_out = own
        .iter()
        .any(|id| !page.emails.contains_key(id) && !page.gone.contains(id));
    let emails = reader.take(own, &mut page.emails, &page.gone)?;
    let mut changes: Vec<RemoteChange> = reader.claim().into_iter().collect();
    state.hidden |= left_out || emails.iter().any(|e| e.keywords.deleted);
    if let Some(pass) = state.passes.first_mut() {
        pass.at.clone_from(&reader.place);
        pass.undated.clone_from(&reader.undated);
        pass.done = pass.done.saturating_add(own.len() as u64);
        pass.total = page.total.or(pass.total);
    }
    if reader.task != Task::Check {
        let is_wanted = |e: &Email| {
            !e.keywords.deleted && state.wants(&e.mailboxes) && !page.newer.contains(&e.id)
        };
        let wanted: Vec<Email> = emails.into_iter().filter(is_wanted).collect();
        count(&mut report.added, wanted.len());
        changes.extend(introduce_labels(wanted.iter()));
        changes.extend(
            wanted
                .into_iter()
                .map(|e| RemoteChange::Upsert(Box::new(e.into_message()))),
        );
    }
    Ok(changes)
}

/// How many messages have been looked at, and how many there are if that is known.
fn progress(state: &State) -> (u64, Option<u64>) {
    let done = state
        .passes
        .iter()
        .map(|p| p.done)
        .fold(0, u64::saturating_add);
    let total: Option<u64> = state
        .passes
        .iter()
        .map(|p| p.total.map(|t| t.max(p.done)))
        .try_fold(0, |a, t| Some(u64::saturating_add(a, t?)));
    (done, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(change: Option<RemoteChange>) -> Option<(Timestamp, Timestamp, Vec<String>)> {
        change.map(|c| match c {
            RemoteChange::RetainIds {
                from,
                until,
                present,
            } => (from, until, present),
            other => panic!("{other:?}"),
        })
    }
    fn reader(task: Task, at: Option<Place>, end: Option<Timestamp>) -> Reader {
        Reader::new(
            &Pass {
                at,
                ..Pass::new(task, None, None)
            },
            end,
        )
    }
    fn place(received_at: Timestamp, id: &str) -> Option<Place> {
        Some(Place {
            received_at,
            id: Some(id.into()),
        })
    }
    /// A `ghost` does not exist any more, and about a `riddle` the server says nothing.
    fn take(r: &mut Reader, messages: &[(&str, Option<Timestamp>)]) -> Result<Vec<Email>> {
        let ids: Vec<String> = messages.iter().map(|m| m.0.to_owned()).collect();
        let email = |(id, received_at): &(&str, Option<Timestamp>)| {
            (
                (*id).to_owned(),
                Email {
                    id: (*id).to_owned(),
                    received_at: *received_at,
                    ..Email::default()
                },
            )
        };
        let is_ghost = |id: &str| id.starts_with("ghost");
        let mut emails = messages
            .iter()
            .filter(|m| !is_ghost(m.0) && !m.0.starts_with("riddle"))
            .map(email)
            .collect();
        let gone = ids.iter().filter(|id| is_ghost(id)).cloned().collect();
        r.take(&ids, &mut emails, &gone)
    }

    #[test]
    fn a_second_is_claimed_when_all_of_it_was_seen() {
        let mut r = reader(Task::All, None, None);
        take(&mut r, &[("a", Some(9)), ("b", Some(7)), ("c", Some(7))]).unwrap();
        assert_eq!(r.place, place(7, "c"));
        assert_eq!(claims(r.claim()), Some((8, i64::MAX, vec!["a".into()])));
        take(&mut r, &[("d", Some(7)), ("e", Some(7))]).unwrap();
        assert_eq!(claims(r.claim()), None);
        take(&mut r, &[("f", Some(3))]).unwrap();
        assert_eq!(
            claims(r.claim()),
            Some((4, 8, ["b", "c", "d", "e"].map(str::to_owned).to_vec()))
        );
        assert_eq!(
            claims(r.last_claim()),
            Some((i64::MIN, 4, vec!["f".into()]))
        );
    }

    #[test]
    fn an_interrupted_second() {
        let resumed = || reader(Task::All, place(7, "c"), Some(2));
        let mut r = resumed();
        r.learn_second(Second::Known(vec!["b".into(), "c".into(), "d".into()]));
        take(&mut r, &[("d", Some(7)), ("f", Some(3))]).unwrap();
        assert_eq!(
            claims(r.claim()),
            Some((4, 8, ["b", "c", "d", "d"].map(str::to_owned).to_vec()))
        );
        assert_eq!(claims(r.last_claim()), Some((2, 4, vec!["f".into()])));
        // Without a complete list nothing is said about that second.
        let mut r = resumed();
        r.learn_second(Second::Unknown);
        take(&mut r, &[("d", Some(7)), ("f", Some(3))]).unwrap();
        assert_eq!(claims(r.claim()).map(|c| (c.0, c.1)), Some((4, 7)));
        // With the anchor gone, the second is read from its start.
        let mut r = resumed();
        assert!(r.anchor_lost());
        assert_eq!(
            r.place,
            Some(Place {
                received_at: 7,
                id: None
            })
        );
        take(&mut r, &[("b", Some(7)), ("d", Some(7)), ("f", Some(3))]).unwrap();
        assert_eq!(
            claims(r.claim()),
            Some((4, 8, ["b", "d"].map(str::to_owned).to_vec()))
        );
        assert!(!reader(Task::All, None, None).anchor_lost());
        // It ends within the second where it was.
        let mut r = reader(Task::All, place(2, "c"), Some(3));
        assert_eq!(claims(r.last_claim()), None);
    }

    #[test]
    fn a_second_is_not_begun_for_ever() {
        let mut restart = Restart::default();
        assert!(!restart.is_in(None) && !restart.is_in(Some(7)));
        for _ in 0..3 {
            assert!((0..MAX_RESTARTS).all(|_| restart.again(Some(7))));
            assert!(restart.is_in(Some(7)) && !restart.again(Some(7)));
            assert!(restart.again(Some(6)), "another one");
        }
    }

    #[test]
    fn a_pass_for_some_mailboxes_claims_nothing() {
        let mut r = reader(Task::Fill(vec!["m".into()]), None, None);
        take(&mut r, &[("a", Some(9)), ("b", Some(7))]).unwrap();
        assert!(r.claim().is_none() && r.last_claim().is_none());
    }

    #[test]
    fn messages_without_a_time_or_a_description() {
        let mut r = reader(Task::All, None, None);
        let emails = take(&mut r, &[("a", Some(9)), ("b", None), ("ghost", Some(5))]).unwrap();
        assert_eq!(
            emails.iter().map(|e| e.received_at).collect::<Vec<_>>(),
            [Some(9), Some(9)]
        );
        assert_eq!(r.place, place(9, "ghost"), "it still marks the place");
        assert_eq!(
            (r.present.len(), r.undated.as_slice()),
            (1, ["b".to_owned()].as_slice())
        );
        // Nothing but ghosts at the very beginning.
        let mut r = reader(Task::All, None, None);
        assert!(
            take(&mut r, &[("ghost1", None), ("ghost2", None)])
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            (claims(r.claim()), r.place),
            (None, place(i64::MAX, "ghost2"))
        );
        // The first of all, and nobody knows when it came. Not at the end of time.
        let emails = take(&mut reader(Task::All, None, None), &[("a", None)]).unwrap();
        assert!((now() - 5..=now()).contains(&emails[0].received_at.unwrap()));
    }

    /// The store may have it under any time below that of the message before.
    #[test]
    fn what_has_no_time_is_never_said_to_be_gone() {
        let names = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
        let mut r = reader(Task::All, None, None);
        take(
            &mut r,
            &[
                ("a", Some(9)),
                ("riddle", None),
                ("b", None),
                ("ghost", None),
                ("c", Some(7)),
            ],
        )
        .unwrap();
        assert_eq!(
            claims(r.claim()),
            Some((8, i64::MAX, names(&["a", "riddle", "b"])))
        );
        // Also when somebody else goes on from there.
        let mut pass = Pass::new(Task::All, None, None);
        (pass.at, pass.undated) = (r.place.clone(), r.undated.clone());
        let mut r = Reader::new(&pass, None);
        take(&mut r, &[("riddle", None), ("d", Some(5))]).unwrap();
        assert_eq!(claims(r.claim()), Some((6, 8, names(&["riddle", "b"]))));
        assert_eq!(
            claims(r.last_claim()),
            Some((i64::MIN, 6, names(&["d", "riddle", "b"])))
        );
        // With too many of them, nothing is said at all, and the state does not grow for ever.
        let riddles: Vec<String> = (0..MAX_UNDATED * 2).map(|n| format!("riddle{n}")).collect();
        let riddles: Vec<(&str, Option<Timestamp>)> =
            riddles.iter().map(|id| (id.as_str(), None)).collect();
        take(&mut r, &riddles).unwrap();
        take(&mut r, &[("e", Some(3))]).unwrap();
        assert!(r.claim().is_none() && r.last_claim().is_none());
        assert_eq!(r.undated.len(), MAX_UNDATED + 1);
    }

    #[test]
    fn a_list_in_the_wrong_order_is_not_used() {
        assert!(
            take(
                &mut reader(Task::All, None, None),
                &[("a", Some(5)), ("b", Some(6))]
            )
            .is_err()
        );
        assert!(
            take(
                &mut reader(Task::All, place(9, "x"), None),
                &[("a", Some(10))]
            )
            .is_err()
        );
    }
}
