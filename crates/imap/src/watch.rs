//! Waiting for news.
//!
//! A connection of its own keeps the inbox open and listens with `IDLE` (RFC 2177). That is about
//! the open mailbox. `NOTIFY` (RFC 5465) adds the others. It would do without `IDLE`, but then
//! Dovecot 2.3 misses changes in the open mailbox that follow each other within a second. Some
//! servers say more than they have to: Stalwart sends the `STATUS` of other mailboxes while idling.
//! All of it is used.
//!
//! Most servers do not have `NOTIFY`. There we ask about the other mailboxes every few minutes, on
//! this same connection, because otherwise the engine would have to sign in each time to do that.
//!
//! On Google the interesting mailbox is `All Mail`. But a message that is archived or gets a label
//! does not leave it, and `IDLE` does not report labels, whereas it leaves the inbox. So we listen
//! to the inbox, and ask about `All Mail` every minute.
//!
//! What comes is only a sign that something has changed, and where. `sync` then finds out what it
//! is, because only there is it known what we have already.
//!
//! A connection can die without anybody telling. So the server has to answer something every few
//! minutes, which also keeps routers and proxies from forgetting about us. After the computer has
//! slept that is due at once.

mod news;
#[cfg(test)]
mod tests;

use crate::{
    facts::Facts,
    google,
    moment::{Moment, after},
    pool::{Pool, too_few},
    scopes::{self, mailbox_of},
    session::{LONG, Outcome, SHORT, Session, outcome},
    wire::{
        command::Command,
        response::{ListItem, MailboxStatus, Response},
    },
};
use news::{Listed, News};
use pr_types::{Error, RemoteSignal, Result, SyncScope};
use std::{collections::HashMap, time::Duration};
use tokio::{sync::mpsc, time::Instant};

/// Everything a mail client may want to know.
const NOTIFY: &str = "NOTIFY SET STATUS (selected (MessageNew MessageExpunge FlagChange)) \
                      (personal (MessageNew MessageExpunge FlagChange MailboxName SubscriptionChange))";
/// So often a server may end `IDLE` right after its beginning before we take that for a no.
const MOST_FAILURES: u32 = 3;
/// About more mailboxes than this we do not ask here. The engine does so every half hour.
pub(crate) const MOST_ASKED: usize = 200;

/// How long things take. Shorter in tests.
#[derive(Debug, Clone, Copy)]
struct Times {
    /// After this time `IDLE` begins anew, and we ask about other mailboxes. Servers log out after
    /// 30 minutes, Google after ten.
    renew: Duration,
    /// The same if there is something that has to be asked about more often.
    soon: Duration,
    /// So long the server may take to answer.
    patience: Duration,
    /// How often we look whether the computer has slept.
    tick: Duration,
}

const TIMES: Times = Times {
    renew: Duration::from_secs(5 * 60),
    soon: Duration::from_secs(60),
    patience: Duration::from_secs(10),
    tick: Duration::from_secs(10),
};

/// Listens until the connection fails, or nobody is interested any more.
pub(crate) async fn watch(
    pool: &Pool,
    facts: &Facts,
    scopes: &[SyncScope],
    signals: &mpsc::Sender<RemoteSignal>,
) -> Result<()> {
    watch_with(pool, facts, scopes, signals, TIMES).await
}

async fn watch_with(
    pool: &Pool,
    facts: &Facts,
    scopes: &[SyncScope],
    signals: &mpsc::Sender<RemoteSignal>,
    times: Times,
) -> Result<()> {
    tokio::select! {
        biased;
        () = signals.closed() => Ok(()),
        () = pool.push_has_to_end() => Err(match pool.is_closed() {
            true => Error::cancelled("The account is being closed"),
            false => too_few(),
        }),
        ended = connect(pool, facts, scopes, signals, times) => ended,
    }
}

async fn connect(
    pool: &Pool,
    facts: &Facts,
    scopes: &[SyncScope],
    signals: &mpsc::Sender<RemoteSignal>,
    times: Times,
) -> Result<()> {
    if pool
        .connector
        .memory
        .after_login()
        .is_some_and(|caps| !caps.has("IDLE"))
    {
        return Err(silent());
    }
    let mut push = pool.open_push().await?;
    let ended = listen(&mut push.session, facts, scopes, signals, times).await;
    ended.map_err(|e| push.failed(e))
}

async fn listen(
    s: &mut Session,
    facts: &Facts,
    scopes: &[SyncScope],
    signals: &mpsc::Sender<RemoteSignal>,
    times: Times,
) -> Result<()> {
    if !s.caps.has("IDLE") {
        return Err(silent());
    }
    let first = scopes
        .iter()
        .min_by_key(|s| s.rank)
        .ok_or_else(|| Error::internal("Nothing to listen for"))?;
    let mailbox = mailbox_of(s, facts, &first.id).await?;
    let mut plan = Plan::new(scopes, first, mailbox, s.quirks.late_push);
    let mut news = News::new(std::mem::take(&mut plan.places));
    begin(s, facts, &plan.open, &mut news).await?;
    let now = Instant::now();
    let count = counted(s);
    let mut listener = Listener {
        s,
        facts,
        scope: first.id.clone(),
        news,
        times,
        phase: Phase::Ending,
        until: now,
        began: now,
        failures: 0,
        count,
        plan,
        asked: None,
        names: None,
    };
    listener.listen(signals).await
}

/// Which mailboxes to listen to, and which to ask about.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    /// The scope of each mailbox.
    places: HashMap<String, String>,
    /// The one that is kept open.
    open: String,
    /// To be asked about whenever `IDLE` begins anew.
    soon: Vec<String>,
    /// To be asked about every few minutes, unless the server tells on its own.
    others: Vec<String>,
}

impl Plan {
    /// `mailbox` is that of the `first` scope. `late`: what `IDLE` says about it cannot be relied
    /// on.
    fn new(scopes: &[SyncScope], first: &SyncScope, mailbox: String, late: bool) -> Self {
        let mut others: Vec<&SyncScope> = scopes.iter().filter(|s| s.id != first.id).collect();
        others.sort_by_key(|s| s.rank);
        let others: Vec<String> = others.into_iter().map(|s| s.id.clone()).collect();
        let mut places: HashMap<String, String> =
            others.iter().map(|id| (id.clone(), id.clone())).collect();
        places.insert(mailbox.clone(), first.id.clone());
        let is_google = first.id == google::LABEL;
        if is_google {
            places.insert("INBOX".into(), first.id.clone());
        }
        Self {
            places,
            open: if is_google {
                "INBOX".to_owned()
            } else {
                mailbox.clone()
            },
            soon: if is_google || late {
                vec![mailbox]
            } else {
                Vec::new()
            },
            others: others.into_iter().take(MOST_ASKED).collect(),
        }
    }
}

fn silent() -> Error {
    Error::unsupported("The server does not tell when something changes")
}

/// Opens the mailbox, and switches on `NOTIFY` if the server has it.
async fn begin(s: &mut Session, facts: &Facts, open: &str, news: &mut News) -> Result<()> {
    let mut commands = vec![Command::open(open, true, s.utf8, "")];
    if s.caps.has("NOTIFY") {
        commands.push(Command::new(NOTIFY));
    }
    let utf8 = s.utf8;
    let outcomes = s
        .run(&commands, LONG, &mut |_, r| {
            if let Response::Mailbox(c) = r
                && let Some(status) = MailboxStatus::parse(c)
            {
                news.learn(news.place(&status.name, utf8, facts), status);
            }
        })
        .await?;
    let mut outcomes = outcomes.into_iter();
    outcomes.next().transpose()?;
    if let Some(Err(_)) = outcomes.next() {
        s.give_up("NOTIFY");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// `IDLE` was sent.
    Beginning,
    Idling,
    /// `DONE` was sent.
    Ending,
}

struct Listener<'a> {
    s: &'a mut Session,
    facts: &'a Facts,
    /// The scope of the open mailbox.
    scope: String,
    news: News,
    times: Times,
    phase: Phase,
    /// When the phase ends. In the first and the last one, it is the server's turn until then.
    until: Instant,
    /// When the current `IDLE` began.
    began: Instant,
    failures: u32,
    /// Number of messages, and how often some were removed, as reported last.
    count: (u32, u32),
    plan: Plan,
    /// When we have asked about all mailboxes.
    asked: Option<Instant>,
    /// Stands for the names of all mailboxes at that time.
    names: Option<u64>,
}

/// A response in our own terms.
enum Heard {
    Status(String, MailboxStatus),
    Listed(String, Listed),
    /// Something about a message in the open mailbox.
    Message,
    /// The server is listening to us, that is, to `DONE`.
    Ready,
    Done(Outcome),
    /// There was more to tell than the server wanted to (RFC 5465, 5.8).
    Overflow,
    Other,
}

/// `place` knows which mailbox is meant by a name.
fn heard(r: Response<'_>, place: impl Fn(&[u8]) -> String) -> Heard {
    match r {
        Response::Mailbox(c) => {
            MailboxStatus::parse(c).map_or(Heard::Other, |s| Heard::Status(place(&s.name), s))
        }
        Response::List(c) => ListItem::parse(c).map_or(Heard::Other, |i| {
            let listed = Listed {
                gone: i.has("nonexistent"),
                subscribed: i.has("subscribed"),
            };
            Heard::Listed(place(&i.name), listed)
        }),
        Response::Fetch(..) => Heard::Message,
        Response::Continue(_) => Heard::Ready,
        Response::Done(_, answer) => Heard::Done(outcome(&answer)),
        Response::Status(a) if a.code.is("NOTIFICATIONOVERFLOW") => Heard::Overflow,
        _ => Heard::Other,
    }
}

impl Listener<'_> {
    async fn listen(&mut self, signals: &mpsc::Sender<RemoteSignal>) -> Result<()> {
        self.look_around().await?;
        self.idle().await?;
        let mut last = Moment::now();
        let mut tick = after(Instant::now(), self.times.tick);
        loop {
            let now = Instant::now();
            let due = self.news.due();
            let is_due = due.is_some_and(|d| d <= now);
            let wake = tick
                .min(self.until)
                .min(due.filter(|_| !is_due).unwrap_or(tick));
            let utf8 = self.s.utf8;
            tokio::select! {
                biased;
                place = signals.reserve(), if is_due => {
                    let Ok(place) = place else { return Ok(()) };
                    if let Some(signal) = self.news.next(self.facts, now) {
                        place.send(signal);
                    }
                }
                response = self.s.next(LONG) => {
                    let what = heard(response?.1, |name| self.news.place(name, utf8, self.facts));
                    self.take(what).await?;
                }
                () = tokio::time::sleep_until(wake) => {
                    let now = Instant::now();
                    let mut is_over = now >= self.until;
                    if is_over && self.phase != Phase::Idling {
                        return Err(Error::network("The server does not answer any more"));
                    }
                    if now >= tick {
                        let slept = last.elapsed().1;
                        (last, tick) = (Moment::now(), after(now, self.times.tick));
                        is_over |= slept;
                    }
                    if is_over && self.phase == Phase::Idling {
                        self.s.queue_raw(b"DONE\r\n");
                        self.enter(Phase::Ending);
                    }
                }
            }
        }
    }

    fn enter(&mut self, phase: Phase) {
        let time = match phase {
            Phase::Idling if self.plan.soon.is_empty() => self.times.renew,
            Phase::Idling => self.times.soon,
            _ => self.times.patience,
        };
        (self.phase, self.until) = (phase, after(Instant::now(), time));
    }

    /// Asks about mailboxes, if it is time for that.
    async fn look_around(&mut self) -> Result<()> {
        let is_first = self.asked.is_none();
        let all = self.asked.is_none_or(|t| t.elapsed() >= self.times.renew)
            && !self.s.caps.has("NOTIFY");
        let others = self.plan.others.iter().filter(|_| all);
        let ids: Vec<&str> = self
            .plan
            .soon
            .iter()
            .chain(others)
            .map(String::as_str)
            .collect();
        let answer = scopes::ask(self.s, self.facts, &ids, all, SHORT).await?;
        self.count = counted(self.s);
        if answer.restless {
            self.news.changed(&self.scope);
        }
        for id in ids {
            match self
                .facts
                .status(id)
                .filter(|_| answer.answered.contains(id))
            {
                Some(status) if is_first => self.news.learn(id.to_owned(), status),
                Some(status) => self.news.status(id.to_owned(), status, self.facts),
                None => self.news.is_gone(id),
            }
        }
        if all
            && self
                .names
                .replace(answer.names)
                .is_some_and(|names| names != answer.names)
        {
            self.news.mailboxes();
        }
        if all || is_first {
            self.asked = Some(Instant::now());
        }
        Ok(())
    }

    async fn idle(&mut self) -> Result<()> {
        self.s.send(&Command::new("IDLE")).await?;
        self.began = Instant::now();
        self.enter(Phase::Beginning);
        Ok(())
    }

    async fn take(&mut self, what: Heard) -> Result<()> {
        // The session keeps count.
        let count = counted(self.s);
        if std::mem::replace(&mut self.count, count) != count {
            self.news.changed(&self.scope);
        }
        match what {
            Heard::Status(id, status) => self.news.status(id, status, self.facts),
            Heard::Listed(id, listed) => self.news.listed(id, listed),
            Heard::Message => self.news.changed(&self.scope),
            Heard::Ready if self.phase == Phase::Beginning => {
                self.enter(Phase::Idling);
                self.news.listening();
            }
            Heard::Done(result) => {
                if self.phase != Phase::Ending {
                    self.was_ended(result)?;
                }
                self.look_around().await?;
                self.idle().await?;
            }
            Heard::Overflow => {
                // From now on we hear about the open mailbox only.
                self.s.give_up("NOTIFY");
                self.news.everything();
            }
            Heard::Ready | Heard::Other => {}
        }
        Ok(())
    }

    /// The server has ended `IDLE`. Some do when they have something to say, some after a time of
    /// their own. But it must not become a busy loop.
    fn was_ended(&mut self, result: Outcome) -> Result<()> {
        let is_refused = result.is_err() && self.phase == Phase::Beginning;
        let is_early = self.began.elapsed() < self.times.patience;
        self.failures = if is_early {
            self.failures.saturating_add(1)
        } else {
            0
        };
        if is_refused || self.failures >= MOST_FAILURES {
            self.s.give_up("IDLE");
            let e = silent();
            return Err(match result.err().and_then(|r| r.error.detail) {
                Some(words) => e.with_detail(words),
                None => e,
            });
        }
        Ok(())
    }
}

fn counted(s: &Session) -> (u32, u32) {
    s.selected
        .as_ref()
        .map_or((0, 0), |o| (o.exists, o.removals))
}
