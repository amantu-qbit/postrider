//! Mail that filters send on to somebody else.
//!
//! A message goes out exactly once, whenever the program ends:
//!
//! 1. An *order* is written down before the store forgets that the message is new. If the program ends
//!    between the two, the filters decide a second time, and find the order there.
//! 2. A task of the session carries the orders of an account out, for as long as it takes. It needs the
//!    complete message, which may have to come from the server first.
//! 3. The id of an order is also the Message-ID of what goes out. If the program ends after the
//!    message was handed to the outbox and before the order was marked, the outbox gets the same
//!    message again and can tell by its id.
//!
//! What is done stays in the list for a day, to recognise repetitions and to count: more than
//! [`MOST_A_DAY`] for one filter is a loop nobody has thought of, or a mistake.

use super::{At, letter};
use crate::account::{Account, Arriving};
use crate::filters;
use crate::outbox;
use crate::session::Session;
use pr_store::{StoredFile, StoredMessage};
use pr_types::api::{Rule, RuleAction};
use pr_types::{
    AccountId, Error, ErrorKind, MessageHeaders, MessageId, Priority, Result, RuleId, Timestamp,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;

/// For each filter.
pub(super) const MOST_A_DAY: usize = 100;
pub(super) const DAY: i64 = 24 * 3600;
/// So long somebody can be on holiday without a connection. After that nobody waits for it any more.
const MONTH: i64 = 30 * DAY;
/// Name of the note with the [`Book`]. It is one for all accounts, because a filter can be, too.
const NOTE: &str = "forwards";
/// Hardly any server takes larger messages.
pub(super) const LARGEST: u64 = 40 << 20;
/// Before the next attempt. A message that has just been moved has its new address after a moment.
const PAUSE: Duration = Duration::from_secs(2);
const LONGEST_PAUSE: Duration = Duration::from_secs(30 * 60);
/// So often a server may say that it does not have a message, within more than a day.
const GIVE_UP: u32 = 6;

#[derive(Default)]
pub(crate) struct Memory {
    /// As it is on the disk. `None` if that is not known for sure.
    book: tokio::sync::Mutex<Option<Book>>,
    /// Accounts whose orders are being carried out, with the bell for new ones. Only changed by
    /// whoever has the book.
    at_work: Mutex<HashMap<AccountId, Arc<Notify>>>,
    /// The outbox has these, but the book could not be written since.
    posted: Mutex<HashSet<String>>,
    /// For whoever has a complete message in memory. One at a time, however many accounts there are.
    writing: tokio::sync::Mutex<()>,
}

#[cfg(test)]
impl Memory {
    /// Whether nobody has anything to do.
    pub fn is_idle(&self) -> bool {
        self.at_work
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    pub fn ring(&self, account: AccountId) {
        let at_work = self.at_work.lock().unwrap_or_else(PoisonError::into_inner);
        at_work
            .get(&account)
            .into_iter()
            .for_each(|bell| bell.notify_one());
    }
}

/// One message to be sent to one address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Order {
    /// See [`identity`].
    pub id: String,
    pub rule: RuleId,
    pub account: AccountId,
    pub message: MessageId,
    pub to: String,
    /// When it got into this state.
    pub at: Timestamp,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    Open,
    /// The outbox has it.
    Sent,
    /// It would have gone around in circles, the user has changed the filter, or somebody else has
    /// forwarded it already.
    Dropped,
    /// The message disappeared before anybody could get it, or is too large.
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Book {
    orders: Vec<Order>,
    /// Messages beyond the limit: how many, and when the last one came.
    refused: BTreeMap<RuleId, (u32, Timestamp)>,
}

impl Book {
    fn count(&self, rule: RuleId, state: impl Fn(State) -> bool) -> usize {
        self.orders
            .iter()
            .filter(|o| o.rule == rule && state(o.state))
            .count()
    }

    fn enter(&mut self, order: Order) {
        if self.orders.iter().any(|o| o.id == order.id) {
            return;
        }
        if self.count(order.rule, |s| s != State::Dropped) < MOST_A_DAY {
            self.orders.push(order);
            return;
        }
        let refused = self.refused.entry(order.rule).or_default();
        *refused = (refused.0.saturating_add(1), order.at);
    }

    fn forget(&mut self, now: Timestamp) {
        let age = |at: Timestamp| now.saturating_sub(at);
        self.orders
            .retain(|o| age(o.at) < if o.state == State::Open { MONTH } else { DAY });
        self.refused.retain(|_, (_, at)| age(*at) < DAY);
    }

    /// What the user should know about a filter.
    fn remark(&self, rule: RuleId) -> Option<String> {
        let mut out = Vec::new();
        let refused = self.refused.get(&rule).map_or(0, |(n, _)| *n);
        if refused > 0 {
            let more = if refused == 1 {
                "one more was"
            } else {
                &format!("{refused} more were")
            };
            out.push(format!(
                "It forwards at most {MOST_A_DAY} messages a day, and {more} not forwarded."
            ));
        } else if self.count(rule, |s| s != State::Dropped) >= MOST_A_DAY {
            out.push(format!("It has forwarded {MOST_A_DAY} messages within a day and will not forward more for now."));
        }
        match self.count(rule, |s| s == State::Failed) {
            0 => {}
            1 => out.push(
                "One message could not be forwarded, because it is too large or was deleted."
                    .into(),
            ),
            n => out.push(format!(
                "{n} messages could not be forwarded, because they are too large or were deleted."
            )),
        }
        Some(out.join(" ")).filter(|r| !r.is_empty())
    }
}

/// The same for the same message, however often the filters look at it, in however many folders it is,
/// and also if two filters want to send it to the same address: that gives one copy.
///
/// Senders with a mistake use one Message-ID for everything, so date and author count as well.
pub(super) fn identity(
    account: &str,
    to: &str,
    message: MessageId,
    headers: &MessageHeaders,
) -> String {
    let mut hash =
        blake3::Hasher::new_derive_key("Postrider: Message-ID of mail that a filter forwards");
    let mut add = |text: &str| {
        hash.update(&(text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    };
    add(&account.to_lowercase());
    add(&to.to_lowercase());
    match &headers.message_id {
        Some(id) => {
            add(id);
            add(&headers.date.map(|d| d.to_string()).unwrap_or_default());
            add(headers.from.first().map_or("", |a| &a.email));
        }
        None => add(&format!("message {message}")),
    }
    hash.finalize().to_hex().chars().take(32).collect()
}

/// Read the book, change it, and write it if that made a difference. Whatever goes wrong on the way, what
/// is in memory never differs from what is on the disk.
async fn with_book<T>(s: &Session, change: impl FnOnce(&mut Book) -> T) -> Result<T> {
    let mut slot = s.arrivals.forwards.book.lock().await;
    let before = match slot.take() {
        Some(book) => book,
        None => read(s).await?,
    };
    let mut book = before.clone();
    let result = change(&mut book);
    if book != before {
        book.forget(s.now());
        let text = serde_json::to_string(&book)
            .map_err(|_| Error::internal("A list could not be written"))?;
        s.store.set_note(None, NOTE, Some(&text)).await?;
    }
    *slot = Some(book);
    Ok(result)
}

async fn read(s: &Session) -> Result<Book> {
    let Some(text) = s.store.note(None, NOTE).await? else {
        return Ok(Book::default());
    };
    Ok(serde_json::from_str(&text).unwrap_or_else(|_| {
        tracing::error!("the list of mail to be forwarded cannot be read");
        Book::default()
    }))
}

/// Write down what is to be sent. It is as safe as anything the store is told after this has returned.
pub(super) async fn order(s: &Session, orders: Vec<Order>) -> Result<()> {
    if orders.is_empty() {
        return Ok(());
    }
    let now = s.now();
    with_book(s, |book| {
        book.forget(now);
        orders.into_iter().for_each(|o| book.enter(o));
    })
    .await
}

/// The same for one message, which has not come into the inbox by a sync.
pub(crate) async fn ask(
    s: &Arc<Session>,
    account: &Account,
    message: &StoredMessage,
    to: Vec<(RuleId, String)>,
) -> Result<()> {
    if to.is_empty() {
        return Ok(());
    }
    let one = |(rule, to): (RuleId, String)| Order {
        id: identity(&account.email, &to, message.id, &message.headers),
        rule,
        account: account.id,
        message: message.id,
        to,
        at: s.now(),
        state: State::Open,
    };
    order(s, to.into_iter().map(one).collect()).await?;
    resume(s, account.id).await
}

/// A filter for every account has become one for each of them.
pub(crate) async fn renamed(
    s: &Session,
    account: AccountId,
    former: RuleId,
    new: RuleId,
) -> Result<()> {
    with_book(s, |book| {
        let orders = book.orders.iter_mut();
        orders
            .filter(|o| o.account == account && o.rule == former)
            .for_each(|o| o.rule = new);
    })
    .await
}

/// What the user should know about filters that forward.
pub(crate) async fn held_back(s: &Session) -> Result<HashMap<RuleId, String>> {
    let now = s.now();
    with_book(s, |book| {
        let mut current = book.clone();
        current.forget(now);
        let rules = current
            .orders
            .iter()
            .map(|o| o.rule)
            .chain(current.refused.keys().copied());
        rules
            .filter_map(|r| Some((r, current.remark(r)?)))
            .collect()
    })
    .await
}

/// Make sure that somebody carries out the open orders of this account.
pub(super) async fn resume(s: &Arc<Session>, account: AccountId) -> Result<()> {
    with_book(s, |book| {
        if !book
            .orders
            .iter()
            .any(|o| o.account == account && o.state == State::Open)
        {
            return;
        }
        let bell = Arc::new(Notify::new());
        {
            let mut at_work = lock(s);
            if let Some(bell) = at_work.get(&account) {
                bell.notify_one();
                return;
            }
            at_work.insert(account, bell.clone());
        }
        s.tasks.spawn(carry_out(Worker {
            session: s.clone(),
            account,
            bell,
        }));
    })
    .await
}

fn lock(s: &Session) -> MutexGuard<'_, HashMap<AccountId, Arc<Notify>>> {
    s.arrivals
        .forwards
        .at_work
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn posted(s: &Session) -> MutexGuard<'_, HashSet<String>> {
    s.arrivals
        .forwards
        .posted
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

struct Worker {
    session: Arc<Session>,
    account: AccountId,
    bell: Arc<Notify>,
}

impl Worker {
    fn leave(&self) {
        let mut at_work = lock(&self.session);
        // Somebody else may have taken over.
        if at_work
            .get(&self.account)
            .is_some_and(|bell| Arc::ptr_eq(bell, &self.bell))
        {
            at_work.remove(&self.account);
        }
    }

    /// What is left to do. If there is nothing, or no account to do it for, nobody is at work any more
    /// when this returns, and the next order starts a new worker.
    async fn open(&self) -> Result<Option<(Arc<Account>, Vec<Order>)>> {
        with_book(&self.session, |book| {
            // The outbox recognises a letter for a month as well. An older order could be the second one for it.
            book.forget(self.session.now());
            let mine = |o: &&Order| o.account == self.account && o.state == State::Open;
            let orders: Vec<Order> = book.orders.iter().filter(mine).cloned().collect();
            match self.session.account(self.account) {
                Ok(account) if !orders.is_empty() => Some((account, orders)),
                _ => {
                    self.leave();
                    None
                }
            }
        })
        .await
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.leave();
    }
}

async fn carry_out(w: Worker) {
    let s = &w.session;
    let mut pause = PAUSE;
    // How often the server did not have a message, although there was a connection.
    let mut missing: HashMap<String, u32> = HashMap::new();
    loop {
        let (mut online, mut trouble) = (None, true);
        match w.open().await {
            Ok(None) => return,
            Ok(Some((account, orders))) => {
                online = Some(account.online());
                trouble = false;
                for order in orders {
                    let Err(e) = carry_out_one(s, &account, &order).await else {
                        pause = PAUSE;
                        continue;
                    };
                    tracing::info!(kind = ?e.kind, "a message could not be forwarded yet");
                    trouble = true;
                    if !concerns_message(&e) {
                        // The others would meet the same.
                        break;
                    }
                    if account.is_online() {
                        let times = missing.entry(order.id.clone()).or_default();
                        *times += 1;
                        // Somebody else has moved or deleted it, or the server is confused.
                        if *times >= GIVE_UP && s.now().saturating_sub(order.at) > DAY {
                            let _ = mark(s, &order, State::Failed).await;
                        }
                    }
                }
            }
            Err(e) => {
                tracing::warn!(kind = ?e.kind, "the list of mail to be forwarded cannot be used")
            }
        }
        if !trouble {
            continue;
        }
        let connected = async {
            match &mut online {
                Some(o) if !*o.borrow() => drop(o.wait_for(|on| *on).await),
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            () = w.bell.notified() => {}
            () = connected => {}
            () = tokio::time::sleep(s.pace(pause)) => {}
        }
        pause = (pause * 3).min(LONGEST_PAUSE);
    }
}

async fn carry_out_one(s: &Arc<Session>, account: &Arc<Account>, order: &Order) -> Result<()> {
    let is_posted = posted(s).contains(&order.id);
    if is_posted {
        return mark(s, order, State::Sent).await;
    }
    match prepare(s, account, order).await? {
        Ok(letter) => send(s, order, letter).await,
        Err(state) => mark(s, order, state).await,
    }
}

fn concerns_message(e: &Error) -> bool {
    !e.is_transient()
        && !e.kind.needs_user()
        && !matches!(e.kind, ErrorKind::Storage | ErrorKind::Cancelled)
}

/// The message as it goes out, or why none does.
async fn prepare(
    s: &Arc<Session>,
    account: &Arc<Account>,
    order: &Order,
) -> Result<std::result::Result<outbox::Letter, State>> {
    if !is_wanted(s, account, order).await? {
        return Ok(Err(State::Dropped));
    }
    let Some(raw) = complete(s, account, order.message).await? else {
        return Ok(Err(State::Failed));
    };
    s.arrivals.at(At::Fetched).await?;
    let _writing = s.arrivals.forwards.writing.lock().await;
    let letter = letter::write(s, order, &raw, LARGEST).await?;
    // All of this can have taken long.
    let is_wanted = is_wanted(s, account, order).await?;
    Ok(letter.filter(|_| is_wanted).ok_or(State::Dropped))
}

/// Whether the filter still says so, and nobody else does it. The user may have thought better of it.
async fn is_wanted(s: &Arc<Session>, account: &Arc<Account>, order: &Order) -> Result<bool> {
    let to = |a: &RuleAction| matches!(a, RuleAction::Forward { to } if to.eq_ignore_ascii_case(&order.to));
    let applies = |r: &Rule| r.enabled && r.account_id.is_none_or(|a| a == order.account);
    let rules = s.store.rules().await?;
    let is_wanted = rules
        .iter()
        .any(|r| r.id == order.rule && applies(r) && r.actions.iter().any(to));
    let forward = filters::Forward {
        rule: order.rule,
        to: &order.to,
        message: order.message,
        at: order.at,
    };
    Ok(is_wanted && filters::is_ours(s, account, forward).await?)
}

/// The complete message, from the server if it is not here. `None` if it no longer exists or is too
/// large.
async fn complete(
    s: &Arc<Session>,
    account: &Arc<Account>,
    id: MessageId,
) -> Result<Option<StoredFile>> {
    let fits = |file: &StoredFile| file.len() <= LARGEST;
    // For the text of some messages, like encrypted ones, all of it is needed. Somebody may be getting it
    // right now, and it would be a waste to do so twice. If this fails, the reason comes up again below.
    drop(account.texts(s, &[id], Priority::Background).await);
    if let Some(file) = s.store.raw(id).await? {
        return Ok(Some(file).filter(fits));
    }
    let message = match s.store.message(id).await {
        Err(e) if e.kind == ErrorKind::NotFound => return Ok(None),
        m => m?,
    };
    if message.size > LARGEST {
        return Ok(None);
    }
    let Some(at) = &message.r#ref else {
        return Err(Error::not_found(
            "This message is being moved at the moment",
        ));
    };
    let mut file = s.store.create_file()?;
    let arriving = Arriving::default();
    let mut out = arriving.counting(&mut file);
    let call = account
        .link
        .provider
        .fetch_raw(at, Priority::Background, &mut out);
    let fetched = account.answer(&arriving, call).await;
    account.heard(fetched.as_ref().err());
    fetched?;
    s.store.set_raw(id, file.finish(false).await?).await?;
    Ok(s.store.raw(id).await?.filter(fits))
}

/// Hand it to the outbox and cross it off. Not to be stopped between the two.
async fn send(s: &Arc<Session>, order: &Order, letter: outbox::Letter) -> Result<()> {
    let (tx, done) = tokio::sync::oneshot::channel();
    let (session, order) = (s.clone(), order.clone());
    s.tasks.finish(async move {
        let both = async {
            outbox::post(&session, letter).await?;
            posted(&session).insert(order.id.clone());
            session.arrivals.at(At::Posted).await?;
            mark(&session, &order, State::Sent).await
        };
        let _ = tx.send(both.await);
    });
    done.await
        .map_err(|_| Error::cancelled("The program is about to end"))?
}

async fn mark(s: &Session, order: &Order, state: State) -> Result<()> {
    let now = s.now();
    with_book(s, |book| {
        if let Some(o) = book.orders.iter_mut().find(|o| o.id == order.id) {
            (o.state, o.at) = (state, now);
        }
    })
    .await?;
    posted(s).remove(&order.id);
    Ok(())
}
