//! One copy in Sent, whoever puts it there.
//!
//! Some servers keep a copy of what they send, and others leave that to us. If both did it there would be
//! two, and if neither did, none. [`habits`] knows what a server does. If nobody knows it yet, we look into Sent
//! before we upload our copy, and remember whether there was one already.
//!
//! Where a copy is expected, we look for it several times. The sync that finds it settles the matter in the
//! store, because the copy takes the place of the message we have. Only if it has not turned up after ten
//! minutes, and Sent has been read since, do we upload ours.
//!
//! Until it is filed, the store shows the message in its conversation, and in Sent as if the copy were there.

use super::habits::{self, Habit, Mailbox, Place};
use super::{diary, is_gone, lock, operations_queued};
use crate::account::Account;
use crate::session::Session;
use pr_store::Unfiled;
use pr_types::api::{OutboxItem, OutboxState};
use pr_types::{AccountId, OutboxId, Result, Timestamp};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// When to look into Sent, counted from when the message was sent.
const LOOKS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(60),
    Duration::from_secs(600),
];
/// How many of them are enough to find out what a server does.
const FIRST: usize = 2;
/// After the last look the server has to say that there is nothing. Until then somebody asks about that,
/// less and less often.
const SHORTEST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// So long somebody waits for the connection before they hear that a message is in doubt.
const DOUBT: Duration = Duration::from_secs(600);
/// For the last look to have an effect.
const EFFECT: Duration = Duration::from_secs(5);

/// A message whose copy we are waiting for.
struct Wait {
    account: AccountId,
    habit: Habit,
    /// How long ago it was sent when we saw it first.
    age: Duration,
    since: Instant,
    /// How often we have looked.
    looks: usize,
    last: Option<LastLook>,
}

/// Sent has to be read from beginning to end after this one before we know that there is no copy.
struct LastLook {
    /// Counted from when the message was sent.
    at: Duration,
    /// When Sent had been read for the last time.
    read_at: Option<Timestamp>,
    /// A sync was under way that may have passed Sent before the message was there. That it ends proves
    /// nothing, but every one after it does.
    is_early: bool,
}

pub(super) async fn run(s: &Arc<Session>) {
    let mut waiting = HashMap::new();
    let mut is_first = true;
    loop {
        let next = match round(s, &mut waiting, is_first).await {
            Ok(next) => {
                is_first = false;
                next
            }
            Err(error) => {
                tracing::warn!(%error, "sent messages could not be filed");
                Some(LONGEST_PAUSE)
            }
        };
        let next = async {
            match next {
                Some(wait) => tokio::time::sleep(s.pace(wait)).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = s.outbox.filing.notified() => {}
            () = next => {}
        }
    }
}

/// See to everything that is not filed yet. Returns when to look again.
async fn round(
    s: &Arc<Session>,
    waiting: &mut HashMap<OutboxId, Wait>,
    is_first: bool,
) -> Result<Option<Duration>> {
    // Before we ask what is unfiled: nobody says this of a message before it is.
    let settled = s.outbox.diary.settled(s).await;
    let unfiled = s.store.unfiled().await?;
    for id in &settled {
        if unfiled.iter().all(|u| u.outbox_id != *id) {
            s.outbox.diary.is_filed(s, *id).await;
        }
    }
    // What is not in there any more has turned up by itself.
    let found: Vec<Wait> = waiting
        .extract_if(|id, _| unfiled.iter().all(|u| u.outbox_id != *id))
        .map(|(_, w)| w)
        .collect();
    for w in found.iter().filter(|w| w.habit == Habit::Unknown) {
        if s.account(w.account).is_ok() {
            habits::learn(s, w.account, Habit::Kept).await?;
        }
    }

    let mut places: HashMap<AccountId, Place> = HashMap::new();
    let mut next: Option<Duration> = None;
    for u in unfiled {
        let Ok(account) = s.account(u.account_id) else {
            continue;
        };
        let place = match places.entry(account.id) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => new.insert(habits::place(s, &account).await?),
        };
        // What was not there in the first round was sent just now, even if the clock was moved since then.
        let age = match is_first {
            true => Duration::from_secs(u64::try_from(s.now() - u.sent_at).unwrap_or(0)),
            false => Duration::ZERO,
        };
        let wait = match see_to(s, &account, place, &u, age, waiting).await? {
            Step::Wait(wait) => wait,
            Step::Leave => continue,
            Step::File(habit) => {
                waiting.remove(&u.outbox_id);
                if !file(s, &account, &place.sent, u.outbox_id).await? {
                    continue;
                }
                if settled.contains(&u.outbox_id) {
                    // The server may never have had it, so that shows nothing about the server.
                    s.outbox.diary.is_filed(s, u.outbox_id).await;
                    continue;
                }
                match (habit, &place.sent) {
                    (Habit::Unknown, Mailbox::Here { .. }) => {
                        habits::learn(s, account.id, Habit::Leaves).await?;
                        // The others need not wait any longer.
                        Duration::ZERO
                    }
                    // It has changed its mind. The next message will show.
                    (Habit::Kept, _) => {
                        habits::learn(s, account.id, Habit::Unknown).await?;
                        continue;
                    }
                    _ => continue,
                }
            }
        };
        next = Some(next.map_or(wait, |n| n.min(wait)));
    }
    Ok(next)
}

/// Put our copy into Sent. Returns whether that was necessary.
async fn file(s: &Session, account: &Account, sent: &Mailbox, id: OutboxId) -> Result<bool> {
    let changes = match s.store.file_in_sent(id).await {
        Ok(changes) => changes,
        Err(e) if is_gone(&e) => return Ok(false),
        Err(e) => return Err(e),
    };
    let item = changes.outbox.iter().find(|i| i.id == id);
    let thread = item.map(|i| i.thread_id);
    s.tell(changes);
    operations_queued(s, account.id);
    let Some(thread) = thread else {
        // Another one has turned up at the last moment.
        return Ok(false);
    };
    habits::we_have_filed(s, account.id, sent, thread).await?;
    Ok(true)
}

/// What to do for a message of which there is no copy in Sent.
enum Step {
    /// Look at it again after this time.
    Wait(Duration),
    /// There will be none if we do not put it there, because the server does this.
    File(Habit),
    /// The server says that there is one, and nobody can see it from here.
    Leave,
}

/// `age`: how long ago it was sent, if we have not seen it before.
async fn see_to(
    s: &Arc<Session>,
    account: &Account,
    place: &Place,
    u: &Unfiled,
    age: Duration,
    waiting: &mut HashMap<OutboxId, Wait>,
) -> Result<Step> {
    let habit = if u.expected {
        Habit::Keeps
    } else {
        place.habit
    };
    let sent = match &place.sent {
        Mailbox::Here { remote_id, .. } => Some(remote_id.as_str()),
        Mailbox::Elsewhere if matches!(habit, Habit::Keeps | Habit::Kept) => {
            return Ok(Step::Leave);
        }
        _ => None,
    };
    let mut read_at = place.sent.read_at();
    let looks = match (habit, sent) {
        (_, None) | (Habit::Leaves, _) => 0,
        (Habit::Unknown, _) => FIRST,
        (Habit::Keeps | Habit::Kept, _) => LOOKS.len(),
    };
    let w = waiting.entry(u.outbox_id).or_insert_with(|| Wait {
        account: account.id,
        habit,
        age,
        since: Instant::now(),
        looks: 0,
        last: None,
    });
    let elapsed = w.age + w.since.elapsed() * s.hurry();
    let look = || {
        sent.into_iter()
            .for_each(|sent| account.mailbox_changed(sent))
    };
    // After a long time once is enough.
    let due = LOOKS
        .iter()
        .take(looks)
        .filter(|at| **at <= elapsed)
        .count();
    let is_early = |last: &LastLook| last.is_early && last.read_at != read_at;
    if looks == 0 || due < looks {
        // It was the last one as far as we knew then.
        w.last = None;
        if due > w.looks {
            w.looks = due;
            look();
        }
    } else if w.last.as_ref().is_none_or(is_early) {
        let Some(last) = last_look(s, account, elapsed, w.last.is_some()).await? else {
            return Ok(Step::Wait(SHORTEST_PAUSE));
        };
        read_at = last.read_at;
        (w.looks, w.last) = (due, Some(last));
        look();
    }
    let pause = match (&w.last, LOOKS.get(w.looks)) {
        // Sent has been read since the last look, and there was no copy.
        (Some(last), _) if last.read_at != read_at => None,
        (Some(last), _) => {
            let since = elapsed.saturating_sub(last.at);
            if since >= LONGEST_PAUSE {
                look();
            }
            Some(match account.is_online() {
                true => since.clamp(SHORTEST_PAUSE, LONGEST_PAUSE),
                false => LONGEST_PAUSE,
            })
        }
        (None, Some(at)) if w.looks < looks => Some(at.saturating_sub(elapsed)),
        _ => None,
    };
    if let Some(pause) = pause {
        return Ok(Step::Wait(pause));
    }
    // The sync that has read Sent may have found it since this round began. The next one learns from that.
    if looks > 0 {
        let unfiled = s.store.unfiled().await?;
        if unfiled.iter().all(|still| still.outbox_id != u.outbox_id) {
            return Ok(Step::Wait(Duration::ZERO));
        }
    }
    Ok(Step::File(habit))
}

/// `None` if this is not the moment for it. `is_second`: an earlier one has proved nothing.
async fn last_look(
    s: &Session,
    account: &Account,
    at: Duration,
    is_second: bool,
) -> Result<Option<LastLook>> {
    // Every sync holds the turn until it has noted when it ended.
    let turn = tokio::time::timeout(Duration::ZERO, account.turn()).await;
    let read_at = habits::mailbox(s, account).await?.read_at();
    let last = LastLook {
        at,
        read_at,
        is_early: turn.is_err() && !is_second,
    };
    // Nobody would notice that another one has ended in the same second.
    Ok((read_at != Some(s.now())).then_some(last))
}

/// How many are looking for a message in doubt.
#[derive(Default)]
pub(super) struct Searches(Mutex<HashMap<OutboxId, usize>>);

impl Searches {
    pub fn begin(&self, id: OutboxId) {
        *lock(&self.0).entry(id).or_default() += 1;
    }
    /// Returns whether that was the last one.
    pub fn end(&self, id: OutboxId) -> bool {
        let mut all = lock(&self.0);
        let left = all.get(&id).map_or(0, |n| n.saturating_sub(1));
        match left {
            0 => drop(all.remove(&id)),
            _ => drop(all.insert(id, left)),
        }
        left == 0
    }
    /// If so, they tell the user what has come of it.
    pub fn are_on(&self, id: OutboxId) -> bool {
        lock(&self.0).contains_key(&id)
    }
}

/// Nobody knows whether this message was sent. If the server keeps copies, one in Sent is the proof, and
/// then the user does not have to do anything. Otherwise they are told.
pub(super) fn look_for(s: &Arc<Session>, item: &OutboxItem) {
    let (me, id, account) = (s.clone(), item.id, item.account_id);
    s.outbox.searches.begin(id);
    s.tasks.spawn(async move {
        let s = &me;
        if let Err(error) = look_around(s, account).await {
            tracing::warn!(%error, "it could not be found out whether a message was sent");
        }
        // Before the look at the message. If one of its other copies hides the doubt at this moment, whoever
        // deals with that one sees that nobody is looking any more.
        if !s.outbox.searches.end(id) {
            return;
        }
        let still = match s.store.outbox().await {
            Ok(all) => all
                .into_iter()
                .find(|i| i.id == id && i.state == OutboxState::Uncertain),
            Err(_) => return,
        };
        if let Some(item) = still {
            diary::tell(s, &item).await;
        }
    });
}

async fn look_around(s: &Arc<Session>, account: AccountId) -> Result<()> {
    let Ok(account) = s.account(account) else {
        return Ok(());
    };
    let place = habits::place(s, &account).await?;
    let sent = match place.sent {
        Mailbox::Here { remote_id, .. } if place.habit != Habit::Leaves => remote_id,
        _ => return Ok(()),
    };
    // What has brought the doubt may have cut off everything else as well.
    let mut online = account.online();
    let is_back = online.wait_for(|on| *on);
    let _ = tokio::time::timeout(s.pace(DOUBT), is_back).await;
    let mut waited = Duration::ZERO;
    for at in LOOKS.into_iter().take(LOOKS.len() - 1) {
        tokio::time::sleep(s.pace(at - waited)).await;
        account.mailbox_changed(&sent);
        waited = at;
    }
    tokio::time::sleep(s.pace(EFFECT)).await;
    Ok(())
}
